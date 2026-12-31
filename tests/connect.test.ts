import { test } from "node:test";
import assert from "node:assert/strict";
import { execFile, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { promisify } from "node:util";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { connect, createServer, type AddressInfo, type Server } from "node:net";
import { Session } from "../src/analyze.ts";
import { engine, reason, Unreachable } from "../src/engine.ts";
import { hostUrl } from "../src/host-url.ts";
import { nativeBinary } from "../src/native.ts";
import { mysqlStandIn } from "./mysql-stand-in.ts";
import { PG, PG_TLS, MYSQL, driver, measureTrips, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, postgresMessages, recording } from "./helpers.ts";

const noPg = !PG && "REYLO_TEST_PG names no server";
const noPgTls = !PG_TLS && "REYLO_TEST_PG_TLS names no server";
const noMysql = !MYSQL && "REYLO_TEST_MYSQL names no server";
// Node listens on no Unix socket on Windows, where a path names a named pipe.
const noUnixSockets = process.platform === "win32" && "Node opens no Unix socket on Windows";

/** A Unix socket in a directory of its own that pipes each connection to the TCP server `url` names, as a server listening on its socket. */
async function socketFor(url: string, name: string): Promise<{ dir: string; path: string; server: Server }> {
  const { hostname, port } = new URL(url);
  const dir = mkdtempSync(join(tmpdir(), "reylo-sock-"));
  const path = join(dir, name);
  const server = createServer((client) => {
    const upstream = connect(Number(port), hostname);
    client.on("error", () => upstream.destroy());
    upstream.on("error", () => client.destroy());
    client.pipe(upstream).pipe(client);
  });
  await new Promise<void>((done) => server.listen(path, done));
  return { dir, path, server };
}

test("reason reads a refused connection, an AggregateError with no message of its own", () => {
  const refused = Object.assign(new AggregateError([new Error("connect ECONNREFUSED ::1:1"), new Error("connect ECONNREFUSED 127.0.0.1:1")], ""), { code: "ECONNREFUSED" });
  assert.equal(reason(refused), "connect ECONNREFUSED ::1:1; connect ECONNREFUSED 127.0.0.1:1");
  assert.equal(reason(Object.assign(new Error(""), { code: "ETIMEDOUT" })), "ETIMEDOUT");
});

test("the engine reports a connection the server refuses as Unreachable, on Postgres and on MySQL", async () => {
  // A URL that names its user, which a machine's PGUSER (a Windows runner's) would otherwise make a refusal.
  for (const [dialect, url] of [["postgres", "postgres://postgres@127.0.0.1:1/x"], ["mysql", "mysql://root@127.0.0.1:1/x"]] as const) {
    const [r] = await Promise.allSettled([(await engine(dialect)).open(url)]);
    assert.equal(r!.status, "rejected", dialect);
    const e = (r as PromiseRejectedResult).reason;
    assert.ok(e instanceof Unreachable, `${dialect}: expected Unreachable, got ${e}`);
    assert.match(e.message, /refused/i, dialect);
  }
});

test("a Postgres URL that requires channel binding signs in over TLS, as a hosted Postgres's URLs ask", { skip: noPgTls }, async () => {
  // SCRAM's channel binding ties the password exchange to the TLS connection by the hash of the
  // server's certificate; `channel_binding=require` alone asks for TLS too.
  for (const query of ["sslmode=require&channel_binding=require", "channel_binding=require"]) {
    const c = await (await engine("postgres")).open(`${PG_TLS}?${query}`);
    assert.deepEqual((await c.analyze("select 1 as x")).columns.map((col) => col.name), ["x"], query);
    await c.close();
  }
});

test("a connection that fails at every address reports what a server answered, not only the last address's error", async () => {
  // A Postgres backend exits after a FATAL. On Windows the socket can reset before the client
  // reads it. Send AuthenticationOk and ErrorResponse and leave the close to the client.
  const fields = Buffer.from('SFATAL\0VFATAL\0C3D000\0Mdatabase "reylo_no_such_database" does not exist\0\0');
  const header = Buffer.alloc(5);
  header[0] = 0x45; // E
  header.writeInt32BE(4 + fields.length, 1);
  const server = createServer((socket) => {
    socket.on("data", postgresMessages(true, (_, startup) => {
      assert.ok(startup.includes("database\0reylo_no_such_database\0"));
      socket.write(Buffer.concat([Buffer.from("R\0\0\0\x08\0\0\0\0"), header, fields]));
    }));
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    // A refused address on either side: neither URL order nor the last error puts the answer first.
    const host = `127.0.0.1:${(server.address() as AddressInfo).port}`;
    const url = `postgres://postgres@127.0.0.1:2,${host},127.0.0.1:1/reylo_no_such_database?sslmode=disable`;
    await assert.rejects((await engine("postgres")).open(url), (e: unknown) => {
      assert.ok(e instanceof Unreachable);
      assert.equal(e.message.split("; ")[0], `${host}: database "reylo_no_such_database" does not exist`);
      assert.match(e.message, /127\.0\.0\.1:2: error connecting to server/);
      assert.match(e.message, /127\.0\.0\.1:1: error connecting to server/);
      assert.equal((e.cause as NodeJS.ErrnoException).code, "3D000");
      return true;
    });
  } finally {
    server.close();
  }
});

test("analyses waiting on a server that never answers fail together, at the one connect timeout", { timeout: 30_000 }, async () => {
  // A server that accepts the socket and never says anything: the engine gives up after its connect
  // timeout, and every analysis that waited on that one connection fails with it.
  const silent = createServer((socket) => socket.on("error", () => {}));
  await new Promise<void>((resolve) => silent.listen(0, "127.0.0.1", resolve));
  const root = mkdtempSync(join(tmpdir(), "reylo-silent-"));
  writeFileSync(join(root, "package.json"), "{}");
  const session = await Session.open(root, { DATABASE_URL: `postgres://postgres@127.0.0.1:${(silent.address() as AddressInfo).port}/x` });
  try {
    const t0 = Date.now();
    const results = await Promise.all([session.analyze("select 1"), session.analyze("select 2"), session.analyze("select 3")]);
    for (const r of results) {
      assert.ok(!r.ok);
      assert.equal(r.code, 5);
      assert.match(r.message, /^Cannot connect to the database at 127\.0\.0\.1:\d+\/x/);
    }
    assert.ok(Date.now() - t0 < 15_000, `took ${Date.now() - t0} ms`);
  } finally {
    await session.close();
    silent.close();
  }
});

test("the files a Postgres URL names are resolved from the working directory, as libpq resolves them", async () => {
  const { url } = await hostUrl("postgres://u@h/d?sslmode=verify-ca&sslrootcert=certs/root.pem&sslcert=%2Fabs%2Fc.pem&sslkey=k.pem&application_name=a+b");
  const params = new URLSearchParams(url.slice(url.indexOf("?") + 1));
  assert.equal(params.get("sslrootcert"), resolve("certs/root.pem"));
  assert.equal(params.get("sslcert"), resolve("/abs/c.pem"));
  assert.equal(params.get("sslkey"), resolve("k.pem"));
  // Every other parameter is passed on as written.
  assert.match(url, /&application_name=a\+b$/);
  assert.equal((await hostUrl("postgres://u@h/d?sslrootcert=system")).url, "postgres://u@h/d?sslrootcert=system");
  assert.equal((await hostUrl("mysql://root@h/d?ssl=true")).url, "mysql://root@h/d?ssl=true");
});

test("the engine refuses Supabase's transaction pooler before it connects, naming the session pooler, and keeps the password out of the message", async () => {
  const [r] = await Promise.allSettled([(await engine("postgres")).open("postgresql://postgres.abc:secret@aws-1-us-east-1.pooler.supabase.com:6543/postgres?sslmode=require")]);
  assert.equal(r!.status, "rejected");
  const e = (r as PromiseRejectedResult).reason as Error;
  assert.ok(!(e instanceof Unreachable), `expected a refusal, got ${e}`);
  assert.match(e.message, /^aws-1-us-east-1\.pooler\.supabase\.com:6543 is Supabase's transaction pooler, .*: point direct_url in \.reylo\.yaml at its session pooler, port 5432 on the same host, or at the direct connection$/);
  assert.doesNotMatch(e.message, /secret/);
});

test("a URL that names a Unix socket is opened through a bridge, on Postgres and on MySQL", { skip: noUnixSockets || noPg || noMysql }, async () => {
  const pg = await socketFor(PG!, ".s.PGSQL.5432");
  const my = await socketFor(MYSQL!, "mysql.sock");
  const { pathname: database, username } = new URL(PG!);
  try {
    for (const [dialect, url] of [
      ["postgres", `postgres://${username}@/${database.slice(1)}?host=${pg.dir}`],
      ["postgres", `postgres://${username}@${encodeURIComponent(pg.dir)}/${database.slice(1)}`],
      // A socket carries no TLS, whichever way the URL asks for it.
      ["postgres", `postgres://${username}@/${database.slice(1)}?host=${pg.dir}&ssl=true`],
      ["postgres", `postgres://${username}@/${database.slice(1)}?host=${pg.dir}&sslmode=verify-full`],
      ["mysql", `mysql://root@localhost/?socketPath=${encodeURIComponent(my.path)}`],
    ] as const) {
      const c = await (await engine(dialect)).open(url);
      assert.deepEqual((await c.analyze("select 1 as x")).columns.map((col) => col.name), ["x"], url);
      // The bridge's token never reaches the server, which shows a session's attributes to its accounts.
      if (dialect === "mysql") assert.deepEqual(await c.query("select count(*) from performance_schema.session_connect_attrs where attr_name = 'reylo_bridge'", []), [[0]]);
      await c.close();
    }
  } finally {
    pg.server.close();
    my.server.close();
  }
});

test("reylo analyze opens a Postgres Unix socket itself, without TLS, and reads no certificate file named for TLS", { skip: noUnixSockets || noPg }, async () => {
  const pg = await socketFor(PG!, ".s.PGSQL.5432");
  const { pathname: database, username } = new URL(PG!);
  const project = mkdtempSync(join(tmpdir(), "reylo-sock-project-"));
  try {
    const url = `postgres://${username}@/${database.slice(1)}?host=${pg.dir}&sslmode=verify-ca&sslrootcert=${encodeURIComponent(join(pg.dir, "missing.pem"))}`;
    writeFileSync(join(project, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\n`);
    writeFileSync(join(project, "q.sql"), "select 1 as x");
    // Run asynchronously: the socket's server is this process's, which a synchronous run would stall.
    const run = await new Promise<{ code: number | null; stdout: string; stderr: string }>((done) => {
      const child = spawn(nativeBinary(), ["analyze", "q.sql", "--format", "json"], { cwd: project, timeout: 30_000 });
      let stdout = "", stderr = "";
      child.stdout.on("data", (chunk) => (stdout += chunk));
      child.stderr.on("data", (chunk) => (stderr += chunk));
      child.on("close", (code) => done({ code, stdout, stderr }));
    });
    assert.equal(run.code, 0, run.stderr + run.stdout);
    assert.deepEqual(JSON.parse(run.stdout).result.columns.map((col: { name: string }) => col.name), ["x"]);
  } finally {
    pg.server.close();
  }
});

test("a json or jsonb column of a Postgres query reads as its value", { skip: noPg }, async () => {
  const c = await (await engine("postgres")).open(PG!);
  try {
    const rows = await c.query(`select '{"a": [1, null]}'::pg_catalog.jsonb as b, '[true]'::pg_catalog.json as j, null::pg_catalog.jsonb as n`, []);
    assert.deepEqual(rows, [[{ a: [1, null] }, [true], null]]);
  } finally {
    await c.close();
  }
});

test("Postgres: dropping a test database lets the last client disconnect without terminating it", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase("reylo_closing");
  const last = driver("postgres")(url, { max: 1 });
  // Hold a session past the start of DROP, as a pool can after end() resolves. Only let it go
  // once the server holds the database lock, without guessing how long either connection takes.
  let pid: number;
  try {
    pid = (await last`select pg_backend_pid() as pid`)[0].pid;
  } catch (error) {
    await last.end();
    await drop();
    throw error;
  }
  const disconnect = async () => {
    try {
      const deadline = Date.now() + 10_000;
      while (!(await last`select 1 from pg_locks where locktype = 'object' and classid = 'pg_database'::regclass
        and objid = (select oid from pg_database where datname = current_database()) and mode = 'AccessExclusiveLock' and granted`).length) {
        assert.ok(Date.now() < deadline, "the drop never locked the database");
      }
      assert.equal((await last`select pg_backend_pid() as pid`)[0].pid, pid);
    } finally {
      await last.end();
    }
  };
  await Promise.all([drop(), disconnect()]);
});

test("Postgres: where the role or the database sets another DateStyle than ISO, a statement that returns a date is an error before it runs", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_datestyle", "create table orders (id int primary key, ships_on date not null, placed_at timestamptz not null, days date[] not null, open tstzrange not null)");
  try {
    await sql.unsafe(`alter database ${new URL(url).pathname.slice(1)} set datestyle = 'SQL, DMY'`);
    const diagnostics = async (at: string, statement: string) => {
      const c = await (await engine("postgres")).open(at);
      try {
        return (await c.analyze(statement)).diagnostics.map((d) => [d.code, d.message] as const);
      } finally {
        await c.close();
      }
    };
    const dated = await diagnostics(url, "select id, ships_on from orders");
    assert.deepEqual(dated.map(([code]) => code), [24]);
    assert.match(dated[0]![1], /^Column "ships_on" holds a date or a time, which this database writes in the SQL style \(its DateStyle is SQL, DMY, set on the role, the database or the server\) and \.run\(\) reads in the ISO style alone: set it to ISO, /);
    // Inside an array too; not inside JSON, which is ISO's text under every style, and not where no date is returned.
    assert.deepEqual((await diagnostics(url, "select days from orders")).map(([code]) => code), [24]);
    assert.deepEqual(await diagnostics(url, "select to_jsonb(o) - 'open' as o, placed_at::text as written from orders o"), []);
    // A range is its text there too, in the session's style.
    assert.deepEqual((await diagnostics(url, "select jsonb_agg(jsonb_build_object('open', open)) as doc from orders")).map(([code]) => code), [24]);
    assert.deepEqual(await diagnostics(url, "select id from orders"), []);
    // The style the URL sets is the session's, as the message says.
    assert.deepEqual(await diagnostics(`${url}?options=-c%20datestyle%3DISO`, "select id, ships_on from orders"), []);
  } finally {
    await drop();
  }
});

test("Postgres: an analysis waits on another session's lock for at most 10 s, or the session's own shorter lock_timeout, once per statement, and nothing is kept as the statement's error", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_lock_wait", "create table users (id bigint primary key, name text not null); create table orders (id bigint primary key)");
  const e = await engine("postgres");
  const setting = async (at: string, name = "lock_timeout") => {
    const c = await e.open(at);
    try {
      return ((await c.query(`select pg_catalog.current_setting('${name}')`, [])) as [[string]])[0][0];
    } finally {
      await c.close();
    }
  };
  const c = await e.open(`${url}?options=-c%20lock_timeout%3D1s`);
  // The session a request of `c` runs on: the server's word for which connection answered, which no runner's speed changes.
  const session = async () => Number(((await c.query("select pg_catalog.pg_backend_pid()", [])) as [[unknown]])[0][0]);
  try {
    assert.equal(await setting(url), "10s");
    assert.equal(await setting(`${url}?options=-c%20lock_timeout%3D1min`), "10s");
    assert.equal(await setting(`${url}?options=-c%20lock_timeout%3D1s`), "1s");
    // A backend waiting on a lock notices its client gone by this check alone, which a server on a platform it cannot check on refuses; the bound on the wait holds either way.
    const checks = await sql.begin((tx: any) => tx.unsafe("set local client_connection_check_interval = '100ms'")).then(() => true, () => false);
    assert.equal(await setting(url, "client_connection_check_interval"), checks ? "100ms" : "0");
    const locked = (err: Error) => !(err instanceof Unreachable) && err.message === "A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_timeout. Run it again once the lock is released: pg_locks lists the session that holds it";
    // An alter table left open in another session holds the table's lock until its transaction ends.
    await sql.begin(async (tx: any) => {
      await tx.unsafe("alter table users add column email text");
      const waited = await session();
      await assert.rejects(c.analyze("select id, name from users where id = :id"), locked);
      // A lock timeout retires the session that waited, with any describe still queued behind the lock on it: the next request runs on a session of its own.
      const shaped = await session();
      assert.notEqual(shaped, waited);
      // A statement that the engine describes more than once, for its JSON shape, stops at its first lock timeout too (the replay's own tests hold a round to that), and its session goes the same way.
      await assert.rejects(c.analyze("select to_jsonb(u) as u from users u"), locked);
      assert.notEqual(await session(), shaped);
      // The next statement waits behind none of those describes: it answers while the lock is still held.
      assert.deepEqual((await c.analyze("select id from orders")).columns.map((col) => col.name), ["id"]);
    });
    assert.deepEqual((await c.analyze("select id, name from users where id = :id")).columns.map((col) => col.name), ["id", "name"]);
  } finally {
    await c.close();
    await drop();
  }
});

test("Postgres: an analysis cancelled while it waits on another session's lock, as by a statement_timeout shorter than the engine's bound, fails and nothing is kept as the statement's error", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_lock_cancel", "create table users (id bigint primary key, name text not null)");
  const c = await (await engine("postgres")).open(`${url}?options=-c%20statement_timeout%3D1s`);
  try {
    await sql.begin(async (tx: any) => {
      await tx.unsafe("alter table users add column email text");
      await assert.rejects(c.analyze("select id, name from users where id = :id"), (err: Error) => !(err instanceof Unreachable) && err.message === "The server cancelled the analysis of this statement: canceling statement due to statement timeout (57014)");
    });
    assert.deepEqual((await c.analyze("select id, name from users where id = :id")).columns.map((col) => col.name), ["id", "name"]);
  } finally {
    await c.close();
    await drop();
  }
});

test("Postgres: an analysis whose describe is cancelled before another of its round waits out lock_timeout fails at the lock timeout, and the next statement on the same handle answers while the lock is still held", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_lock_cancel_round", "create table posts (id bigint primary key); create table orders (id bigint primary key)");
  const e = await engine("postgres");
  const c = await e.open(`${url}?options=-c%20lock_timeout%3D1s`);
  const watch = await e.open(url);
  // Three WITH queries over one table, which the engine describes together in one round once the catalog's answers are kept.
  const statement = (x: number, y: number, z: number) => `with a as (select id from posts where id = ${x}), b as (select id from posts where id = ${y}), c as (select id from posts where id = ${z}) select a.id as a_id, b.id as b_id, c.id as c_id from a, b, c`;
  try {
    const session = Number(((await c.query("select pg_catalog.pg_backend_pid()", [])) as [[unknown]])[0][0]);
    await c.analyze(statement(4, 5, 6));
    await sql.begin(async (tx: any) => {
      await tx.unsafe("lock table posts in access exclusive mode");
      const analyzing = c.analyze(statement(1, 2, 3));
      for (let tries = 0; ((await watch.query(`select pid from pg_catalog.pg_stat_activity where pid = ${session} and wait_event_type = 'Lock'`, [])) as unknown[]).length === 0; tries++) {
        assert.ok(tries < 100, "the analysis never waited for the table's lock");
        await new Promise((done) => setTimeout(done, 50));
      }
      // The round's first describe is cancelled; the next waits out lock_timeout, the rest still queued behind it.
      await watch.query(`select pg_catalog.pg_cancel_backend(${session})`, []);
      await assert.rejects(analyzing, (err: Error) => !(err instanceof Unreachable) && err.message === "A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_timeout. Run it again once the lock is released: pg_locks lists the session that holds it");
      assert.deepEqual((await c.analyze("select id from orders")).columns.map((col) => col.name), ["id"]);
      // The session is given up on, with the round's last describe still queued on it: the handle goes on in another.
      assert.notEqual(Number(((await c.query("select pg_catalog.pg_backend_pid()", [])) as [[unknown]])[0][0]), session);
    });
  } finally {
    await watch.close();
    await c.close();
    await drop();
  }
});

test("Postgres: an analysis whose describe is the deadlock victim of a session that locks the tables it joins in the other order fails, and nothing is kept as the statement's error", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_deadlock", "create table t1 (id bigint primary key, a text not null); create table t2 (id bigint primary key, b text not null)");
  const e = await engine("postgres");
  const c = await e.open(url);
  const watch = await e.open(url);
  const statement = "select t1.a, t2.b from t1 join t2 on t2.id = t1.id where t1.id = :id";
  try {
    const session = Number(((await c.query("select pg_catalog.pg_backend_pid()", [])) as [[unknown]])[0][0]);
    let analyzing: Promise<unknown> | undefined;
    await sql.begin(async (tx: any) => {
      // This session checks for a deadlock long after the analysis's does, at its default of 1 s, so the analysis is the one chosen to end it.
      await tx.unsafe("set local deadlock_timeout = '30s'");
      await tx.unsafe("lock table t2 in access exclusive mode");
      // The describe holds t1, which it reads first, and waits for t2.
      analyzing = c.analyze(statement).then(() => "answered", (err: Error) => err);
      for (let tries = 0; ((await watch.query(`select pid from pg_catalog.pg_stat_activity where pid = ${session} and wait_event_type = 'Lock'`, [])) as unknown[]).length === 0; tries++) {
        assert.ok(tries < 100, "the analysis never waited for t2's lock");
        await new Promise((done) => setTimeout(done, 50));
      }
      // Waiting for t1 closes the cycle, and the lock is granted once the describe has ended.
      await tx.unsafe("lock table t1 in access exclusive mode");
    });
    const failed = await analyzing;
    assert.ok(failed instanceof Error && !(failed instanceof Unreachable), `the analysis ${String(failed)}`);
    assert.equal(failed.message, "The server failed the analysis of this statement for a reason of its own, so run it again: deadlock detected (40P01)");
    assert.deepEqual((await c.analyze(statement)).columns.map((col) => col.name), ["a", "b"]);
  } finally {
    await watch.close();
    await c.close();
    await drop();
  }
});

test("Postgres: a session a lock timeout gives up on is closed, so a role allowed one connection analyzes the next statement while the lock is still held", { skip: pgLive }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_lock_one", "create table users (id bigint primary key, name text not null); create table orders (id bigint primary key)");
  if (!(await sql.begin((tx: any) => tx.unsafe("set local client_connection_check_interval = '100ms'")).then(() => true, () => false))) {
    await drop();
    t.skip("this server cannot notice a client gone while a statement waits on a lock, as Postgres on Windows cannot");
    return;
  }
  const role = `reylo_lock_one_${process.pid}`;
  const sessions = async () => ((await sql.unsafe(`select pid from pg_catalog.pg_stat_activity where usename = '${role}'`)) as unknown[]).length;
  await sql.unsafe(`drop role if exists ${role}`);
  await sql.unsafe(`create role ${role} login connection limit 1`);
  const at = new URL(url);
  at.username = role;
  // Longer than the replacement is asked again for, so that only the server's check for a client gone ends the old session's queued wait in time.
  const c = await (await engine("postgres")).open(`${at.href}?options=-c%20lock_timeout%3D3s`);
  try {
    await sql.begin(async (tx: any) => {
      await tx.unsafe("alter table users add column email text");
      // The engine describes this statement more than once, for its JSON shape, so a describe is still queued behind the lock on the session given up on.
      await assert.rejects(c.analyze("select to_jsonb(u) as u from users u"), (err: Error) => err.message.startsWith("A table this statement names is locked by another session"));
      // At once, on the same handle: the role's one slot is the old session's until the server has seen it close.
      assert.deepEqual((await c.analyze("select id from orders")).columns.map((col) => col.name), ["id"]);
    });
    assert.equal(await sessions(), 1);
  } finally {
    await c.close();
    await sql.unsafe(`select pg_catalog.pg_terminate_backend(pid) from pg_catalog.pg_stat_activity where usename = '${role}'`);
    await sql.unsafe(`drop role if exists ${role}`);
    await drop();
  }
});

test("Postgres: a lock or cancellation in the middle of a window belongs to that file alone", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_window", "create table held (id int primary key); create table free (id int primary key)");
  const cwd = mkdtempSync(join(tmpdir(), "reylo-window-"));
  const statements = {
    "first.sql": "select id from free",
    "held.sql": "select id from held",
    "bad.sql": "select missing from free",
    "last.sql": "select id from free where id = :id",
  };
  const files = Object.keys(statements);
  for (const [file, text] of Object.entries(statements)) writeFileSync(join(cwd, file), text);
  try {
    await sql.begin(async (tx: any) => {
      await tx.unsafe("lock table held in access exclusive mode");
      for (const [setting, message] of [["lock_timeout", /locked by another session/], ["statement_timeout", /cancelled the analysis/]] as const) {
        const run = spawnSync(nativeBinary(), ["analyze", ...files, "--url", `${url}?options=-c%20${setting}%3D1s`], { cwd, encoding: "utf8", timeout: 20_000 });
        assert.equal(run.status, 1, run.stderr);
        const lines = run.stdout.trim().split("\n").map((line) => JSON.parse(line));
        assert.deepEqual(lines.map((line) => line.file), files);
        assert.deepEqual(lines.map((line) => line.diagnostics.length), [0, 1, 1, 0]);
        assert.match(lines[1].diagnostics[0].message, message);
        assert.match(lines[2].diagnostics[0].message, /missing/);
        assert.match(run.stderr, /held\.sql:[\s\S]*bad\.sql:/);
      }
    });
  } finally {
    await drop();
  }
});

test("Postgres: a window interrupted by a disconnect finishes on a replacement session", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_reopen_window", "create table held (id int primary key)");
  const cwd = mkdtempSync(join(tmpdir(), "reylo-reopen-"));
  writeFileSync(join(cwd, "a.sql"), "select 1 as n");
  writeFileSync(join(cwd, "b.sql"), "select id from held");
  writeFileSync(join(cwd, "c.sql"), "select 2 as n");
  try {
    const done = await sql.begin(async (tx: any) => {
      await tx.unsafe("lock table held in access exclusive mode");
      const closed = promisify(execFile)(nativeBinary(), ["lint", "a.sql", "b.sql", "c.sql", "--url", url], { cwd, env: { ...process.env, NO_COLOR: "1" }, timeout: 20_000 });
      for (let tries = 0; ; tries++) {
        await tx.unsafe("select pg_stat_clear_snapshot()");
        const killed = await tx.unsafe("select pg_terminate_backend(pid) as ended from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock' and pid <> pg_backend_pid()");
        if (killed[0]?.ended) break;
        assert.ok(tries < 100, "the analysis never waited for the table's lock");
        await new Promise((done) => setTimeout(done, 50));
      }
      // Release the lock before waiting for the replacement's describe.
      return { closed };
    });
    assert.match((await done.closed).stdout, /✓ a\.sql\n✓ b\.sql\n✓ c\.sql/);
  } finally {
    await drop();
  }
});

/** `reylo engine postgres`, driven as a host drives it: `ask` gives the answers to its requests, which it writes in one write, so that the program has every line of them when it reads the first, as it has the requests a type check sends at once whenever they reach it before it reads. */
function engineProcess(signal: AbortSignal) {
  // Stopped with the test, so that one that times out leaves no engine waiting.
  const child = spawn(nativeBinary(), ["engine", "postgres"], { stdio: ["pipe", "pipe", "inherit"], signal });
  let buffered = "";
  const waiting: { done: (answer: any) => void; failed: (error: Error) => void }[] = [];
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => {
    buffered += chunk;
    for (let end = buffered.indexOf("\n"); end !== -1; end = buffered.indexOf("\n")) {
      const line = buffered.slice(0, end);
      buffered = buffered.slice(end + 1);
      waiting.shift()?.done(JSON.parse(line));
    }
  });
  // An engine that stops fails what it has not answered, rather than leave the test waiting on it.
  const stopped = (why: string) => {
    for (const request of waiting.splice(0)) request.failed(new Error(`the engine ${why} with a request unanswered`));
  };
  child.on("error", (e) => stopped(`could not start: ${e.message}`));
  child.on("close", (code, signal) => stopped(`stopped (${code ?? signal})`));
  child.stdin.on("error", () => {});
  return {
    ask: (requests: object[]): Promise<any[]> => {
      const answers = requests.map(() => new Promise<any>((done, failed) => waiting.push({ done, failed })));
      child.stdin.write(requests.map((request) => `${JSON.stringify(request)}\n`).join(""));
      return Promise.all(answers);
    },
    end: () => child.stdin.end(),
  };
}

test("Postgres: a late ReadyForQuery from setup neither hides nor splits the first round trip", () => {
  // Windows refuses client_connection_check_interval. The engine can open on that error, before ReadyForQuery.
  const session: (string[] | null)[] = [[]];
  const events = [session];
  const trips = measureTrips(events);
  assert.equal(trips(), 0);
  session.push(["witness"], null, ["schema"]);
  assert.equal(trips(), 1);
  session.push(null, null, ["witness"]);
  assert.equal(trips(), 2);
  events.push([["witness"], ["schema"], null, null]);
  assert.equal(trips(), 3);
});

test("Postgres: statements a host sends at once are analyzed together, their plans' catalog read once, and each answered as it is alone, in order", { skip: pgLive, timeout: 120_000 }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_runs_together", "create table held (id int primary key); create table free (id int primary key, n int not null, at date); create index free_n on free (n)");
  // A DateStyle other than ISO's, so that the statement that returns a date carries its error, and a lock waited for a second.
  const proxy = await recording(`${url}?sslmode=disable&options=-c%20datestyle%3DSQL%2CDMY%20-c%20lock_timeout%3D1s`);
  const statements = [
    "select id, n from free where n = :n",
    "select id from free where n + 1 = :n",
    "select missing from free",
    "select at from free",
    "select f.id from free f join held h on h.id = f.n",
    "insert into held (id) values (:id) returning id",
    // The same statement twice, as two files can hold it.
    "select id from free where n + 1 = :n",
  ];
  const catalog = "x.indkey[0]";
  const plans = "explain (verbose, format json, costs off)";
  type Asked = (p: ReturnType<typeof engineProcess>, runs: object[]) => Promise<any[]>;
  const oneAtATime: Asked = async (p, runs) => {
    const answers = [];
    for (const run of runs) answers.push(...(await p.ask([run])));
    return answers;
  };
  const atOnce: Asked = (p, runs) => p.ask(runs);
  const answered = async (asked: Asked, texts = statements, options = {}) => {
    const p = engineProcess(t.signal);
    try {
      const [opened] = await p.ask([{ op: "open", url: proxy.url, id: 0 }]);
      assert.equal(opened.status, "opened", JSON.stringify(opened));
      const [catalogs, explains, trips] = [proxy.count(catalog), proxy.count(plans), proxy.measureTrips()];
      const answers = await asked(p, texts.map((text, at) => ({ op: "run", conn: opened.conn, sql: text, id: at + 1, ...options })));
      assert.deepEqual(answers.map((answer) => answer.id), texts.map((_, at) => at + 1));
      return { answers, catalogs: proxy.count(catalog) - catalogs, explains: proxy.count(plans) - explains, trips: trips() };
    } finally {
      p.end();
    }
  };
  try {
    const alone = await answered(oneAtATime);
    const together = await answered(atOnce);
    assert.deepEqual(together.answers, alone.answers);
    assert.deepEqual(alone.answers.map((answer) => [answer.status, answer.analysis?.diagnostics.length]), [["analysis", 0], ["analysis", 0], ["analysis", 1], ["analysis", 1], ["analysis", 0], ["analysis", 0], ["analysis", 0]]);
    assert.match(alone.answers[1].analysis.notes.join("\n"), /every row/);
    assert.match(alone.answers[3].analysis.diagnostics[0].message, /DateStyle/);
    // Each statement's plan in a transaction of its own, and the catalog of every table they read once.
    assert.equal(together.explains, alone.explains);
    assert.equal(alone.explains, 5);
    assert.equal(alone.catalogs, alone.explains);
    assert.equal(together.catalogs, 1);
    // Without plans, the analyses alone: their needs asked together wait on fewer round trips than one statement's at a time.
    const [aloneUnplanned, togetherUnplanned] = [await answered(oneAtATime, statements, { scans: false }), await answered(atOnce, statements, { scans: false })];
    assert.deepEqual(togetherUnplanned.answers, aloneUnplanned.answers);
    assert.ok(togetherUnplanned.trips < aloneUnplanned.trips, `${togetherUnplanned.trips} round trips together, ${aloneUnplanned.trips} one at a time`);
    // Another session's lock is the statement's own that names its table: the statements queued behind it on the session the lock retired are analyzed on another.
    const locked = [statements[0]!, "select id from held", statements[1]!];
    const during = await sql.begin(async (tx: any) => {
      await tx.unsafe("lock table held in access exclusive mode");
      return answered(atOnce, locked);
    });
    assert.deepEqual(during.answers.map((answer: any) => answer.status), ["analysis", "locked", "analysis"]);
    assert.deepEqual([during.answers[0], during.answers[2]], [alone.answers[0], alone.answers[1]].map((answer, at) => ({ ...answer, id: [1, 3][at] })));
    // What shows that a command line's window may keep its catalog is never asked here: the call, since the built-ins the engine looks up by name include it.
    assert.equal(proxy.count("pg_catalog.txid_current_snapshot()"), 0);
  } finally {
    proxy.close();
    await drop();
  }
});

/** The schema of the command line's plan tests: a table an index serves and one it doesn't, a partial index, a join, and a partitioned table, whose plan opens each partition where its describe opens the partitioned table alone. */
const PLANNED = "create table held (id int primary key); create table free (id int primary key, n int not null, at date); create index free_n on free (n); create index free_recent on free (at) where at > '2020-01-01'; create table part (id int not null, g int) partition by range (id); create table part_a partition of part for values from (0) to (100); create table part_b partition of part default; create index part_id on part (id)";
test("Postgres: a session reads the schema's fingerprint again only where something was committed since, or where the server can't say", { skip: pgLive, timeout: 120_000 }, async (t) => {
  const { url, sql, drop } = await postgresDatabase("reylo_schema_reads", "create table held (id int)");
  // The server's snapshot as it is, or held at a value of the test's own, whatever another test commits, or named as a
  // function the server lacks, which gives none.
  const snapshot = "pg_catalog.txid_current_snapshot()";
  const role = `reylo_schema_reads_${process.pid}`;
  let given = "";
  const held = (value: string) => `'${value.padEnd(snapshot.length - 2, "-")}'`;
  const proxy = await recording(`${url}?sslmode=disable`, (type, message) => (type === 0x50 && given && message.includes(snapshot) ? Buffer.from(message.toString("latin1").replace(snapshot, given), "latin1") : message));
  const fresh = async () => {
    const p = engineProcess(t.signal);
    const [opened] = await p.ask([{ op: "open", url, id: 0 }]);
    const [answer] = await p.ask([{ op: "schema", conn: opened.conn, id: 1 }]);
    p.end();
    return answer.fingerprint as string;
  };
  const p = engineProcess(t.signal);
  let conn: number;
  /** The fingerprint a session answers, and what it sent for it: reads of the schema, witnesses, round trips. */
  const read = async () => {
    const [reads, witnesses, trips] = [proxy.count("pg_get_viewdef"), proxy.count("pg_conf_load_time"), proxy.measureTrips()];
    const [answer] = await p.ask([{ op: "schema", conn, id: 1 }]);
    assert.equal(answer.status, "schema", JSON.stringify(answer));
    return { fingerprint: answer.fingerprint as string, sent: [proxy.count("pg_get_viewdef") > reads ? 1 : 0, proxy.count("pg_conf_load_time") - witnesses, trips()] };
  };
  const open = async () => ([{ conn }] = await p.ask([{ op: "open", url: proxy.url, id: 0 }]));
  try {
    await open();
    given = held("one");
    const first = await read();
    assert.equal(first.fingerprint, await fresh());
    assert.deepEqual(first.sent, [1, 1, 1], "the witness goes out with the first read");
    for (let again = 0; again < 3; again++) assert.deepEqual(await read(), { fingerprint: first.fingerprint, sent: [0, 1, 1] });
    // One that moved: the schema is read again, with a witness of its own ahead of it.
    given = held("two");
    assert.deepEqual((await read()).sent, [1, 2, 2]);
    assert.deepEqual((await read()).sent, [0, 1, 1]);
    // One that moves at every read is asked alone three times running, then only beside a read, until two find it unmoved.
    for (const value of ["three", "four", "five"]) {
      given = held(value);
      assert.deepEqual((await read()).sent, [1, 2, 2], value);
    }
    given = held("six");
    assert.deepEqual((await read()).sent, [1, 1, 1]);
    assert.deepEqual((await read()).sent, [1, 1, 1]);
    assert.deepEqual((await read()).sent, [0, 1, 1]);
    // The server's own snapshot: a change committed is read at once, and so is one undone.
    given = "";
    await read();
    await sql.unsafe("alter table held add column note text not null");
    const changed = await read();
    assert.notEqual(changed.fingerprint, first.fingerprint);
    assert.equal(changed.fingerprint, await fresh());
    await sql.unsafe("alter table held drop column note");
    assert.equal((await read()).fingerprint, await fresh());
    // A query of the host's own can change what the session reads, its role here, with no witness of it.
    await sql.unsafe(`create schema private; create role ${role}`);
    given = held("seven");
    await open();
    const own = await read();
    assert.deepEqual((await read()).sent, [0, 1, 1]);
    const [set] = await p.ask([{ op: "query", conn: conn!, sql: `select pg_catalog.set_config('role', '${role}', false)`, params: [], id: 1 }]);
    assert.equal(set.status, "rows", JSON.stringify(set));
    const limited = await read();
    assert.deepEqual(limited.sent, [1, 1, 1]);
    assert.notEqual(limited.fingerprint, own.fingerprint);
    // A server that gives none is asked once, and its schema read each time.
    given = "pg_catalog.txid_current_snapshox()";
    assert.equal(given.length, snapshot.length);
    await open();
    assert.deepEqual((await read()).sent, [1, 1, 1]);
    assert.deepEqual((await read()).sent, [1, 0, 1]);
  } finally {
    p.end();
    proxy.close();
    await sql.unsafe(`drop role if exists ${role}`);
    await drop();
  }
});

/** What the engine sends for a statement's plan, and for the catalog of the relations plans read. */
const PLAN = "explain (verbose, format json, costs off)";
const CATALOG = "x.indkey[0]";

type Recording = Awaited<ReturnType<typeof recording>>;

test("Postgres: a tree of SQL files shares one connection per URL, not one per directory", { skip: pgLive }, async () => {
  const { url, drop } = await postgresDatabase("reylo_cli_tree");
  const proxy = await recording(`${url}?sslmode=disable`);
  const cwd = mkdtempSync(join(tmpdir(), "reylo-cli-tree-"));
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG"));
  try {
    // Without a manifest or project file, each directory is a project of its own.
    for (let n = 0; n < 12; n++) {
      const dir = join(cwd, `part${n}`);
      mkdirSync(dir);
      writeFileSync(join(dir, `query${n}.sql`), `select ${n} as n`);
    }
    for (const args of [["analyze", "."], ["lint", "."], ["generate:typescript", ".", "--out", "queries.ts"]] as const) {
      const before = proxy.opened();
      const { stdout } = await promisify(execFile)(nativeBinary(), [...args, "--url", proxy.url], { cwd, env });
      assert.equal(proxy.opened() - before, 1, args[0]);
      if (args[0] === "analyze") assert.equal(stdout.trim().split("\n").length, 12);
    }
    // The same session can serve different projects without sharing their type settings.
    for (const n of [0, 1]) {
      const dir = join(cwd, `part${n}`);
      writeFileSync(join(dir, "package.json"), "{}");
      writeFileSync(join(dir, ".reylo.yaml"), `direct_url: ${proxy.url}\n${n ? "js:\n  codecs:\n    bytes: string\n" : ""}`);
      writeFileSync(join(dir, "bytes.sql"), "select 'a'::bytea as data");
    }
    const before = proxy.opened();
    const { stdout } = await promisify(execFile)(nativeBinary(), ["analyze", "part0/bytes.sql", "part1/bytes.sql", "--format", "typescript"], { cwd, env });
    assert.equal(proxy.opened() - before, 1);
    assert.match(stdout, /data: Uint8Array[^]*data: string/);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
    proxy.close();
    await drop();
  }
});

/**
 * `reylo <command>` over `files`, written to a directory of their own, against the server `proxy` stands in front of:
 * what it printed, and what it sent: each plan's statement by the number in its comment, in the order the plans were
 * sent, the catalog reads, and the connections it made. Each plan must be a transaction of its own, begun and rolled
 * back in its one batch.
 */
async function planned(proxy: Recording, command: "lint" | "analyze", files: Record<string, string>) {
  const cwd = mkdtempSync(join(tmpdir(), "reylo-cli-plans-"));
  for (const [name, text] of Object.entries(files)) writeFileSync(join(cwd, name), text);
  const [catalogs, queries, opened] = [proxy.count(CATALOG), proxy.queries().length, proxy.opened()];
  const env = Object.fromEntries(Object.entries({ ...process.env, NO_COLOR: "1" }).filter(([name]) => name !== "DATABASE_URL" && name !== "REYLO_CONFIG"));
  const child = spawn(nativeBinary(), [command, ...Object.keys(files), "--url", proxy.url], { cwd, env, signal: AbortSignal.timeout(60_000) });
  let [out, err] = ["", ""];
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => (out += chunk));
  child.stderr.setEncoding("utf8").on("data", (chunk: string) => (err += chunk));
  const [status] = (await once(child, "close")) as [number | null];
  const plans = proxy.queries().slice(queries).filter((query) => query.includes(PLAN));
  for (const plan of plans) assert.ok(plan.startsWith("begin; ") && plan.endsWith("; rollback") && plan.split(PLAN).length === 2, plan);
  return { status, out, err, order: plans.map((plan) => Number(/\/\* (\d+) \*\//.exec(plan)?.[1])), catalogs: proxy.count(CATALOG) - catalogs, opened: proxy.opened() - opened };
}

/** `files` run one at a time, each as the only file of its run. */
async function eachAlone(proxy: Recording, command: "lint" | "analyze", files: Record<string, string>) {
  const runs = [];
  for (const [name, text] of Object.entries(files)) runs.push(await planned(proxy, command, { [name]: text }));
  return runs;
}

/** What a `reylo lint` run over one file printed of that file, before the run's last line. */
const ownLines = (run: { out: string }) => run.out.replace(/\n\n(Found|✓ No errors)[^]*$/, "").trimEnd();

/** Whether lint printed an error or a warning in `text`. */
const foundIn = (text: string) => / - (error|warning): /.test(text);

/** Asserts that `together`, one run over every file, printed what each file's own run printed (`alone`), in the files' order, and planned what they planned. */
function printedAsAlone(command: "lint" | "analyze", together: Awaited<ReturnType<typeof planned>>, alone: Awaited<ReturnType<typeof planned>>[]) {
  assert.deepEqual(together.order, alone.flatMap((run) => run.order));
  assert.equal(together.status, Math.max(...alone.map((run) => run.status ?? 2)), together.err);
  if (command === "analyze") {
    // Several statements' lines name their files, which a run of one leaves out.
    assert.deepEqual(
      together.out.trim().split("\n").map((line) => {
        const { file: _, ...descriptor } = JSON.parse(line);
        return descriptor;
      }),
      alone.map((run) => JSON.parse(run.out)),
    );
    assert.equal(together.err, alone.map((run) => run.err).filter(Boolean).join("\n"));
    return;
  }
  // A file's own lines come before the run's last ones, and a problem is a blank line apart from what is beside it.
  const own = alone.map(ownLines);
  const lines = own.map((text, at) => `${at === 0 ? "" : foundIn(text) || foundIn(own[at - 1]!) ? "\n\n" : "\n"}${text}`).join("");
  const files = own.filter(foundIn);
  const partial = own.filter((text) => text.includes("stopped planning")).length;
  const n = alone.length - partial;
  const last = together.out.slice(lines.length);
  assert.equal(together.out.slice(0, lines.length), lines);
  if (files.length === 0) assert.equal(last, `\n\n✓ No errors or missing indexes in ${n} statement${n === 1 ? "" : "s"}\n`);
  else if (files.length === 1) assert.equal(last, alone.find((run) => foundIn(run.out))!.out.slice(files[0]!.length));
  else assert.match(last, new RegExp(`^\\n\\nFound [^\\n]* in ${files.length} files\\.\\n\\n[^\\n]*Files\\n([^\\n]*\\.sql:1\\n){${files.length}}$`));
  assert.equal(together.err, "");
}

test("Postgres: reylo lint and reylo analyze plan each statement in file order, each in a transaction of its own, read the catalog of a table once a window, and print what each file prints alone", { skip: pgLive, timeout: 300_000 }, async () => {
  const { url, drop } = await postgresDatabase("reylo_cli_plans", PLANNED);
  // What shows that nothing has committed since a catalog read, as the server reads it: held fixed, so that nothing
  // another test commits ends what a window keeps; or named as a function the server lacks, which gives none.
  const snapshot = "pg_catalog.txid_current_snapshot()";
  let witness = "";
  // A DateStyle other than ISO's, which a statement that returns a date carries the error of once it is analyzed.
  const proxy = await recording(`${url}?sslmode=disable&options=-c%20datestyle%3DSQL%2CDMY`, (type, message) => (type === 0x50 && witness && message.includes(snapshot) ? Buffer.from(message.toString("latin1").replace(snapshot, witness), "latin1") : message));
  const statements = [
    "select /* 1 */ id from free where n = :n",
    "select /* 2 */ id from free where at = :at",
    // An error Postgres refuses the statement with, and one the engine adds to a finished analysis: neither is planned.
    "select /* 3 */ missing from free",
    "select /* 4 */ at from free where id = :id",
    // A plan Postgres refuses, which is its file's alone.
    "select /* 5 */ id from free where id = 1 / 0",
    // A plan that reads no table, which no catalog read confirms.
    "select /* 6 */ 1 as one",
    "select /* 7 */ * from part where id = :id",
    "select /* 8 */ * from part where g = :g",
    "select /* 9 */ f.id from free f join held h on h.id = f.n where f.at > :at",
    "select /* 10 */ id from held where id = :id",
  ];
  const files = (numbers: readonly number[]) => Object.fromEntries(numbers.map((n) => [`q${String(n).padStart(2, "0")}.sql`, `${statements[n - 1]}\n`]));
  try {
    // Seven files make one of the engine's windows of eight, and ten two. While nothing commits, a table's catalog is read
    // by the first plan of a window that reads it: free, then the partitions, then held; and in the second window, free and
    // held together. With no witness, each plan reads its own, as alone.
    for (const [given, catalogs] of [[`'${"fixed".padEnd(snapshot.length - 2, "-")}'`, 3], ["pg_catalog.txid_current_snapshox()", 6]] as const) {
      assert.equal(given.length, snapshot.length);
      witness = given;
      for (const [numbers, order] of [
        [[1, 2, 6, 7, 8, 9, 10], [1, 2, 6, 7, 8, 9, 10]],
        [[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], [1, 2, 5, 6, 7, 8, 9, 10]],
      ] as const) {
        for (const command of ["lint", "analyze"] as const) {
          const asked = proxy.count(given);
          const together = await planned(proxy, command, files(numbers));
          // A server that gives no witness is asked for none after the session's first plan.
          if (catalogs === 6) assert.equal(proxy.count(given) - asked, 1, command);
          const alone = await eachAlone(proxy, command, files(numbers));
          printedAsAlone(command, together, alone);
          assert.deepEqual(together.order, order);
          assert.equal(alone.reduce((sum, run) => sum + run.catalogs, 0), 6, command);
          assert.equal(together.catalogs, catalogs, `${command} with ${given}`);
          assert.equal(together.opened, 1);
          if (command === "lint" && numbers.length === 10) {
            assert.match(together.out, /^q03\.sql:1:16 - error: .*missing/m);
            assert.match(together.out, /^q04\.sql:1:1 - error: .*DateStyle/m);
            assert.match(together.out, /^» Postgres stopped planning q05\.sql with an error: /m);
          }
        }
      }
    }
  } finally {
    proxy.close();
    await drop();
  }
});

test("Postgres: a plan another session's lock stops is its file's alone, the plans after it read their catalog again on a new session, and nothing is sent after the last", { skip: pgLive, timeout: 120_000 }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_cli_plan_lock", PLANNED);
  let refusing = false;
  // Once a window's first plan is sent, a connection opened in place of its session is refused. The snapshot is held
  // fixed, so that only the session opened in place of the one the lock retired ends what the window keeps.
  const snapshot = "pg_catalog.txid_current_snapshot()";
  const proxy: Recording = await recording(`${url}?sslmode=disable`, (type, message) => {
    if (refusing && type === 0x51 && message.includes(PLAN)) proxy.refuse(true);
    return type === 0x50 && message.includes(snapshot) ? Buffer.from(message.toString("latin1").replace(snapshot, `'${"fixed".padEnd(snapshot.length - 2, "-")}'`), "latin1") : message;
  });
  // The statement's analysis opens the partitioned table, and passes; its plan opens each partition, and stops.
  const locked = "select /* 2 */ * from part where id = :id\n";
  try {
    await sql.begin(async (tx: any) => {
      await tx.unsafe("lock table part_a in access exclusive mode");
      // The lock in the middle of a window: the plan after it, on a new session, reads free's catalog again.
      const middle = { "a.sql": "select /* 1 */ id from free where n = :n\n", "b.sql": locked, "c.sql": "select /* 3 */ id from free where at = :at\n" };
      // The lock on a window's last plan, after a table read whole, with a connection in its place refused.
      const last = { "a.sql": "select /* 1 */ id from free where at = :at\n", "b.sql": locked };
      for (const [files, refused, catalogs, opened] of [[middle, false, 2, 2], [last, true, 1, 1]] as const) {
        for (const command of ["lint", "analyze"] as const) {
          proxy.refuse(false);
          const alone = await eachAlone(proxy, command, files);
          refusing = refused;
          const together = await planned(proxy, command, files);
          refusing = false;
          proxy.refuse(false);
          printedAsAlone(command, together, alone);
          assert.deepEqual(together.order, Object.keys(files).map((_, at) => at + 1));
          assert.deepEqual([together.catalogs, together.opened], [catalogs, opened], command);
          if (command === "lint") assert.match(together.out, /^b\.sql:1:1 - error: A table this statement names is locked by another session/m);
        }
      }
    });
  } finally {
    proxy.close();
    await drop();
  }
});

test("Postgres: a catalog read that fails is its plan's alone, and the next plan of its tables reads it again", { skip: pgLive, timeout: 120_000 }, async () => {
  const { url, drop } = await postgresDatabase("reylo_cli_plan_catalog", PLANNED);
  let breaking = false;
  // The first catalog read names a function the server lacks, as it reaches the server.
  const proxy = await recording(`${url}?sslmode=disable`, (type, message) => {
    if (!breaking || type !== 0x50 || !message.includes(CATALOG)) return message;
    breaking = false;
    return Buffer.from(message.toString("latin1").replace("pg_partition_root", "pg_partition_roox"), "latin1");
  });
  const files = { "a.sql": "select /* 1 */ id from free where n = :n\n", "b.sql": "select /* 2 */ id from free where at = :at\n" };
  try {
    for (const command of ["lint", "analyze"] as const) {
      const [, b] = await eachAlone(proxy, command, files);
      breaking = true;
      const together = await planned(proxy, command, files);
      assert.equal(breaking, false, "no catalog read was sent");
      assert.deepEqual(together.order, [1, 2]);
      // a.sql's read, which failed, and b.sql's of the same table.
      assert.equal(together.catalogs, 2, command);
      if (command === "lint") {
        assert.match(together.out, /^» Postgres stopped planning a\.sql with its indexes unread: /);
        assert.ok(together.out.endsWith(`\n\n${b!.out}`), together.out);
      } else {
        assert.equal(together.err, b!.err);
      }
    }
  } finally {
    proxy.close();
    await drop();
  }
});

test("Postgres: an index another session replaces between two files is read again for the second, as when each is planned alone", { skip: pgLive, timeout: 120_000 }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_cli_plan_swap", "create table invoices (id int primary key, org_id int not null, at date, deleted_at timestamptz); create index invoices_org on invoices (org_id) where deleted_at is null; create index invoices_at on invoices (at)");
  let [plans, swap] = [0, ""];
  // Once the first file's plan and catalog are read, the second file's plan waits while another session commits the swap.
  const proxy = await recording(`${url}?sslmode=disable`, async (type, message) => {
    if (type === 0x51 && message.includes(PLAN) && ++plans === 2 && swap) await sql.begin((tx: any) => tx.unsafe(swap));
    return message;
  });
  try {
    for (const [command, files, change, kept] of [
      // A partial index replaced by a full one of the same name: the second statement's read meets no deleted_at condition.
      ["analyze", { "a.sql": "select id from invoices where org_id = :org and deleted_at is null\n", "b.sql": "select id from invoices where org_id = :org\n" }, "drop index invoices_org; create index invoices_org on invoices (org_id)", /deleted_at/],
      // An index dropped: the second statement's filter on it is a table read whole.
      ["lint", { "a.sql": "select id from invoices where org_id = :org and deleted_at is null\n", "b.sql": "select id from invoices where at = :at\n" }, "drop index invoices_at", /^✓ b\.sql$/m],
    ] as const) {
      [plans, swap] = [0, change];
      const together = await planned(proxy, command, files);
      swap = "";
      const [b] = await eachAlone(proxy, command, { "b.sql": files["b.sql"] });
      if (command === "analyze") {
        const { file: _, ...second } = JSON.parse(together.out.trim().split("\n")[1]!);
        assert.deepEqual(second, JSON.parse(b!.out));
        assert.doesNotMatch(JSON.stringify(second.capabilities.reads), kept);
      } else {
        assert.ok(together.out.endsWith(`\n\n${b!.out}`), together.out);
        assert.doesNotMatch(together.out, kept);
      }
    }
  } finally {
    proxy.close();
    await drop();
  }
});

test("Postgres: a database lost at a window's second plan is met there, after the lines of the file before it, and waited on once", { skip: pgLive, timeout: 60_000 }, async () => {
  const { url, drop } = await postgresDatabase("reylo_cli_plan_lost", PLANNED);
  let plans = 0;
  // The server goes away as the second plan is sent, which never reaches it.
  const proxy: Recording = await recording(`${url}?sslmode=disable`, (type, message) => {
    if (type !== 0x51 || !message.includes(PLAN) || ++plans < 2) return message;
    proxy.cut();
    return Buffer.alloc(0);
  });
  const files = { "a.sql": "select /* 1 */ id from free where at = :at\n", "b.sql": "select /* 2 */ id from free where n = :n\n", "c.sql": "select /* 3 */ * from part where g = :g\n" };
  try {
    const run = await planned(proxy, "lint", files);
    assert.equal(run.status, 2, run.err);
    assert.match(run.out, /^a\.sql:1:\d+ - warning: Postgres reads every row of free/);
    assert.match(run.err, /^reylo lint: b\.sql: cannot reach the database: /);
    // The plan that found it gone tried one connection in its place, and nothing was sent after it.
    assert.deepEqual([plans, run.opened], [2, 2]);
  } finally {
    proxy.close();
    await drop();
  }
});

test("reylo analyze and reylo generate stop waiting on another session's lock at 10 s, as the type check does", { skip: pgLive }, async () => {
  const { url, sql, drop } = await postgresDatabase("reylo_lock_wait_cli", "create table users (id bigint primary key, name text not null)");
  const project = mkdtempSync(join(tmpdir(), "reylo-lock-project-"));
  writeFileSync(join(project, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\n`);
  writeFileSync(join(project, "q.sql"), "select id, name from users where id = :id");
  try {
    await sql.begin(async (tx: any) => {
      await tx.unsafe("alter table users add column email text");
      // The lock is the server's to hold, so a synchronous run stalls nothing it needs.
      // The generator runs under no lock_timeout of its own, so only the engine's bound ends its wait; it reads the schema's fingerprint first, whose catalog functions wait on the same lock. The analysis takes a shorter one from its URL.
      for (const [args, said] of [
        [["analyze", "q.sql", "--url", `${url}?options=-c%20lock_timeout%3D1s`], /A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_timeout/],
        [["generate:rust-sqlx", "q.sql", "--out", "queries.rs"], /A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_timeout/],
      ] as const) {
        const run = spawnSync(nativeBinary(), args, { cwd: project, encoding: "utf8", timeout: 20_000 });
        assert.equal(run.signal, null, `reylo ${args.join(" ")} was still waiting after 20 s`);
        assert.notEqual(run.status, 0, args.join(" "));
        assert.match(run.stderr + run.stdout, said, args.join(" "));
      }
    });
  } finally {
    await drop();
  }
});

test("MySQL: an analysis queued behind an alter table waits for at most 10 s, or the session's own shorter lock_wait_timeout, and nothing is kept as the statement's error", { skip: mysqlLive }, async () => {
  const { url, db, rows, drop } = await mysqlDatabase("reylo_lock_wait", "create table users (id bigint primary key, name text not null)");
  const u = new URL(url);
  const alterer = await driver("mysql2/promise").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const c = await (await engine("mysql")).open(url);
  let altering: Promise<unknown> | undefined;
  try {
    assert.equal(Number(((await c.query("select @@session.lock_wait_timeout", [])) as [[unknown]])[0][0]), 10);
    await c.query("set session lock_wait_timeout = 1", []);
    const statement = "select id, name from users where id = :id";
    // A transaction that has read the table, and an alter table waiting for it to end: every new statement on the table queues behind the alter.
    await db.query("begin");
    await db.query("select * from users");
    altering = alterer.query("alter table users add column email text");
    for (let tries = 0; (await rows("select id from performance_schema.processlist where state = 'Waiting for table metadata lock'")).length === 0; tries++) {
      assert.ok(tries < 100, "the alter table never waited for the table's metadata lock");
      await new Promise((done) => setTimeout(done, 50));
    }
    await assert.rejects(c.analyze(statement), (err: Error) => !(err instanceof Unreachable) && err.message === "A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_wait_timeout. Run it again once the lock is released: SHOW PROCESSLIST lists the session that holds it");
    await db.query("commit");
    await altering;
    assert.deepEqual((await c.analyze(statement)).columns.map((col) => col.name), ["id", "name"]);
  } finally {
    // The open transaction is what the alter waits for: ended first, so that nothing below waits behind it.
    await db.query("rollback").catch(() => {});
    await altering?.catch(() => {});
    await c.close();
    await alterer.end();
    await drop();
  }
});

test("MySQL: an analysis interrupted by KILL QUERY while it waits behind an alter table fails and nothing is kept as the statement's error", { skip: mysqlLive }, async () => {
  const { url, db, rows, drop } = await mysqlDatabase("reylo_lock_kill", "create table users (id bigint primary key, name text not null)");
  const u = new URL(url);
  const alterer = await driver("mysql2/promise").createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database: u.pathname.slice(1) });
  const c = await (await engine("mysql")).open(url);
  let altering: Promise<unknown> | undefined;
  try {
    const session = Number(((await c.query("select connection_id()", [])) as [[unknown]])[0][0]);
    const altererSession = Number(((await alterer.query("select connection_id() as id")) as [[{ id: unknown }]])[0][0].id);
    const statement = "select id, name from users where id = :id";
    // A transaction that has read the table, and an alter table waiting for it to end: the analysis's prepare, sent once the alter waits, queues behind it, within the engine's 10 s bound, until it is killed.
    await db.query("begin");
    await db.query("select * from users");
    altering = alterer.query("alter table users add column email text");
    for (let tries = 0; (await rows(`select id from performance_schema.processlist where id = ${altererSession} and state = 'Waiting for table metadata lock'`)).length === 0; tries++) {
      assert.ok(tries < 100, "the alter table never waited for the table's metadata lock");
      await new Promise((done) => setTimeout(done, 50));
    }
    const analyzing = c.analyze(statement);
    for (let tries = 0; (await rows(`select id from performance_schema.processlist where id = ${session} and state = 'Waiting for table metadata lock'`)).length === 0; tries++) {
      assert.ok(tries < 100, "the analysis never waited for the table's metadata lock");
      await new Promise((done) => setTimeout(done, 50));
    }
    // Its rejection is handled from before the kill, so it is never unhandled for a moment.
    await Promise.all([assert.rejects(analyzing, (err: Error) => !(err instanceof Unreachable) && err.message === "The server interrupted the analysis of this statement: Query execution was interrupted (1317)"), db.query(`kill query ${session}`)]);
    await db.query("commit");
    await altering;
    assert.deepEqual((await c.analyze(statement)).columns.map((col) => col.name), ["id", "name"]);
  } finally {
    // The open transaction is what the alter waits for: ended first, so that nothing below waits behind it.
    await db.query("rollback").catch(() => {});
    await altering?.catch(() => {});
    await c.close();
    await alterer.end();
    await drop();
  }
});

test("a connection the server closed while it sat idle is opened again for the next request, on Postgres and on MySQL", { skip: noPg || noMysql }, async () => {
  for (const [dialect, url, id, kill] of [
    ["postgres", PG!, "select pg_backend_pid()", (n: unknown) => `select pg_terminate_backend(${n})`],
    ["mysql", MYSQL!, "select connection_id()", (n: unknown) => `kill ${n}`],
  ] as const) {
    const e = await engine(dialect);
    const [c, other] = [await e.open(url), await e.open(url)];
    try {
      const [[backend]] = (await c.query(id, [])) as [[unknown]];
      await other.query(kill(backend), []).catch(() => {});
      await new Promise((done) => setTimeout(done, 300));
      assert.deepEqual((await c.analyze("select 2 as y")).columns.map((col) => col.name), ["y"], dialect);
      const [[again]] = (await c.query(id, [])) as [[unknown]];
      assert.notEqual(again, backend, dialect);
    } finally {
      await c.close();
      await other.close();
    }
  }
});

test("a connection waiting on a server that never answers holds up no other connection", { skip: noPg }, async () => {
  const silent = createServer((socket) => socket.on("error", () => {}));
  await new Promise<void>((done) => silent.listen(0, "127.0.0.1", done));
  try {
    const e = await engine("postgres");
    const waiting = e.open(`postgres://postgres@127.0.0.1:${(silent.address() as AddressInfo).port}/x`).catch((err: unknown) => err);
    const healthy = (async () => {
      const c = await e.open(PG!);
      try {
        return (await c.analyze("select 3 as z")).columns.map((col) => col.name);
      } finally {
        await c.close();
      }
    })();
    // The healthy connection's analysis ends while the other still waits out its connect timeout.
    assert.equal(await Promise.race([healthy.then(() => "healthy"), waiting.then(() => "silent")]), "healthy");
    assert.deepEqual(await healthy, ["z"]);
    assert.ok((await waiting) instanceof Unreachable);
  } finally {
    silent.close();
  }
});

test("the engine runs under Node's watch mode", () => {
  // `node --watch` runs its process with WATCH_REPORT_DEPENDENCIES set, which reports each module
  // the process and its workers load to the watcher; the engine's children are no Node processes.
  const script = `const { engine } = await import(${JSON.stringify(new URL("../src/engine.ts", import.meta.url).href)});
const c = await (await engine("sqlite")).open(":memory:");
console.log((await c.analyze("select 1 as x")).columns[0].name);
await c.close();`;
  const run = spawnSync(process.execPath, ["--input-type=module", "-e", script], { env: { ...process.env, WATCH_REPORT_DEPENDENCIES: "1" }, encoding: "utf8", timeout: 30_000 });
  assert.equal(run.stderr, "");
  assert.equal(run.stdout.trim(), "x");
});

/** A connection to `url`'s host and port that writes `bytes`, and resolves with what it read once the bridge closed it. */
async function knock(url: string, bytes: Buffer): Promise<Buffer> {
  const { hostname, port } = new URL(url.replace(/^[a-z]+:/, "http:"));
  const socket = connect(Number(port), hostname);
  const read: Buffer[] = [];
  socket.on("data", (chunk: Buffer) => read.push(chunk));
  socket.on("error", () => {});
  socket.write(bytes);
  await new Promise((done) => socket.on("close", done));
  return Buffer.concat(read);
}

test("the bridge to a Unix socket closes a connection that does not carry its token, before the server reads it", { skip: noUnixSockets }, async () => {
  // Postgres: the socket is not even opened for a connection that does not open with the token.
  const dir = mkdtempSync(join(tmpdir(), "reylo-sock-"));
  let reached = 0;
  const pgSocket = createServer((socket) => {
    reached++;
    socket.destroy();
  });
  await new Promise<void>((done) => pgSocket.listen(join(dir, ".s.PGSQL.5432"), done));
  // MySQL: the server speaks first, so the stand-in is reached, but no login reaches it.
  const standIn = await mysqlStandIn({ version: "8.4.6" });
  const my = await socketFor(`mysql://root@127.0.0.1:${standIn.port}`, "mysql.sock");
  try {
    const pg = await hostUrl(`postgres://postgres@/app?host=${dir}`);
    assert.ok(pg.bridge && pg.url.startsWith("postgres://postgres@127.0.0.1:"), pg.url);
    // A startup message for user postgres, as another local process would send it.
    const startup = Buffer.from("\0\0\0\x24\0\x03\0\0user\0postgres\0database\0app\0\0", "latin1");
    assert.equal((await knock(pg.url, Buffer.concat([startup, startup]))).length, 0);
    assert.equal(reached, 0);
    pg.close();
    const mysql = await hostUrl(`mysql://root@localhost/app?socketPath=${encodeURIComponent(my.path)}`);
    assert.ok(mysql.bridge && mysql.url.startsWith("mysql://root@127.0.0.1:"), mysql.url);
    // A login with no connection attributes, after the greeting the bridge passes on.
    const login = Buffer.alloc(36);
    login.writeUIntLE(32, 0, 3);
    login[3] = 1;
    login.writeUInt32LE(0x200 | 0x8000, 4);
    const greeting = await knock(mysql.url, login);
    assert.ok(greeting.length > 4 && greeting[4] === 10, "the greeting reached the client");
    // The greeting's capabilities offer no TLS, so the login that answers it is read in plain text.
    // After the protocol byte and the version, the connection id (4), the scramble's first part (8) and a filler byte.
    const capabilities = greeting.readUInt16LE(greeting.indexOf(0, 5) + 1 + 4 + 8 + 1);
    assert.equal(capabilities & 0x0800, 0);
    assert.deepEqual(standIn.tried, []);
    mysql.close();
  } finally {
    pgSocket.close();
    my.server.close();
    await standIn.close();
  }
});

test("a socket the bridge cannot open is reported with its reason, a Unix socket or a Windows named pipe", async () => {
  const path = process.platform === "win32" ? String.raw`\\.\pipe\reylo-no-such-socket` : join(mkdtempSync(join(tmpdir(), "reylo-sock-")), "mysql.sock");
  await assert.rejects((await engine("mysql")).open(`mysql://root@localhost/app?socketPath=${encodeURIComponent(path)}`), (e: Error) => e instanceof Unreachable && e.message.startsWith(`cannot open the socket ${path}: connect ENOENT`));
});

test("the bridge opens the MySQL socket mysql2 would, socketPath before socket, a + in its path a space", { skip: process.platform === "win32" && "its paths are Unix sockets, which Windows names as pipes" }, async () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-sock-"));
  for (const [query, path] of [
    [`socket=${dir}/a.sock&socketPath=${dir}/b.sock`, `${dir}/b.sock`],
    [`socketPath=${dir}/b.sock&socket=${dir}/a.sock`, `${dir}/b.sock`],
    [`socketPath=${dir}/a+b.sock`, `${dir}/a b.sock`],
  ]) {
    await assert.rejects((await engine("mysql")).open(`mysql://root@localhost/app?${query}`), (e: Error) => e instanceof Unreachable && e.message.startsWith(`cannot open the socket ${path}: connect ENOENT`), query);
  }
});

test("the URL alone names a Unix socket: PGHOST and PGPORT are never read", async () => {
  const saved = { PGHOST: process.env.PGHOST, PGPORT: process.env.PGPORT };
  process.env.PGHOST = "/var/run/postgresql";
  process.env.PGPORT = "5433";
  try {
    // As on a system with Unix sockets: the bridge itself is a TCP server, which every system opens.
    assert.equal((await hostUrl("postgres://u@/d", "linux")).bridge, undefined);
    const bridged = await hostUrl("postgres://u@/d?host=/var/run/postgresql", "linux");
    assert.ok(bridged.bridge);
    assert.match(bridged.url, /^postgres:\/\/u@127\.0\.0\.1:\d+\/d$/);
    bridged.close();
    // A port the URL leaves out is 5432, and a `port=` it names, even empty, replaces the URL's: libpq reads an empty one as 5432.
    await assert.rejects(hostUrl("postgres://u@/d?host=/var/run/postgresql", "win32"), (e: Error) => /\.s\.PGSQL\.5432,/.test(e.message));
    await assert.rejects(hostUrl("postgres://u@:6543/d?host=/var/run/postgresql&port=", "win32"), (e: Error) => /\.s\.PGSQL\.5432,/.test(e.message));
  } finally {
    for (const [name, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
  }
  // Node opens no Unix socket on Windows, so the URL is refused with what to write instead.
  await assert.rejects(hostUrl("postgres://u@/d?host=/var/run/postgresql", "win32"), (e: Error) => e instanceof Unreachable && /names the Unix socket \/var\/run\/postgresql\/\.s\.PGSQL\.5432, which Node cannot open on Windows: name the server's host and port/.test(e.message));
});
