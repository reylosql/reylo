// What the loader's tests share: the test databases `REYLO_TEST_PG`, `REYLO_TEST_MYSQL`, `REYLO_TEST_CLICKHOUSE` and `REYLO_TEST_SQLSERVER` name and a database of a test's own on each, the drivers `lab/drivers` installs, a statement written by hand compiled by the engine's lexer, and the content mapper run over its JSON-RPC protocol, as the type check runs it.
import { spawn, spawnSync, type ChildProcessWithoutNullStreams } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { createRequire } from "node:module";
import { join } from "node:path";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";
import { reportedDiagnostics } from "../src/mapper-diagnostics.ts";
import { EngineCore, type Dialect } from "../src/engine-core.ts";
import { nativeBinary } from "../src/native.ts";
import { typescriptOfModule } from "./typescript-format.ts";

export const ROOT = join(import.meta.dirname, "..");
export const DRIVERS = join(ROOT, "lab", "drivers", "node_modules");
export const MAPPER = join(ROOT, "src", "mapper.ts");
export const INDEX = pathToFileURL(join(ROOT, "src", "index.ts")).href;
/** What a module a build step writes imports, "reylo/module", as a test that writes one outside the repository reaches it. */
export const MODULE = pathToFileURL(join(ROOT, "src", "module.ts")).href;
export const PG = process.env.REYLO_TEST_PG;
export const MYSQL = process.env.REYLO_TEST_MYSQL;
export const SQLSERVER = process.env.REYLO_TEST_SQLSERVER;
/** The HTTP interface of a throwaway ClickHouse, as `http://127.0.0.1:28123`, whose user may create databases. */
export const CLICKHOUSE = process.env.REYLO_TEST_CLICKHOUSE;
/** A Postgres that takes TLS and asks for a password (SCRAM), with the password in its URL, for the test of channel binding. */
export const PG_TLS = process.env.REYLO_TEST_PG_TLS;
/** Why a test of the live Postgres skips, or `false`. */
export const pgLive = !PG ? "REYLO_TEST_PG names no server" : !existsSync(join(DRIVERS, "postgres")) ? "lab/drivers is not installed" : false;
/** Why a test of the live MySQL skips, or `false`. */
export const mysqlLive = !MYSQL ? "REYLO_TEST_MYSQL names no server" : !existsSync(join(DRIVERS, "mysql2")) ? "lab/drivers is not installed" : false;
/** Why a test of the live SQL Server skips, or `false`. */
export const sqlserverLive = !SQLSERVER ? "REYLO_TEST_SQLSERVER names no server" : !existsSync(join(DRIVERS, "mssql")) ? "lab/drivers is not installed" : false;

/** Why a test of the live ClickHouse skips, or `false`. */
export const clickhouseLive = !CLICKHOUSE ? "REYLO_TEST_CLICKHOUSE names no server" : !existsSync(join(DRIVERS, "@clickhouse", "client")) ? "lab/drivers is not installed" : false;

/** A driver as `lab/drivers` installs it: an ES module's default export, as postgres.js 4's. */
/**
 * Whether the test file expects REYLO_COLUMN_RETYPED warnings, which it says by setting `expected`.
 * Elsewhere one fails the file: a module run on the schema it was built against never warns, so
 * every type the suites run is checked for a false warning.
 */
export const retypedWarnings = { expected: false };
process.on("warning", (w: Error & { code?: string }) => {
  if (w.code === "REYLO_COLUMN_RETYPED" && !retypedWarnings.expected) throw new Error(`a module warned of a retyped column on a schema no migration changed: ${w.message}`);
});

/**
 * Removes a fixture a compiler or the engine ran in. Windows lets go of a process's files only
 * once it is gone, a moment after a stopped compiler's pipes close, so a removal right after one
 * can meet EPERM; Node tries a removal again on that error.
 */
export function removeFixture(path: string): void {
  rmSync(path, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

export function driver(name: string): any {
  const pkg = name.startsWith("@") ? name.split("/").slice(0, 2).join("/") : name.split("/")[0]!;
  const m = createRequire(join(DRIVERS, pkg, "package.json"))(name);
  return m?.[Symbol.toStringTag] === "Module" && "default" in m ? m.default : m;
}

let sqlite3: Promise<any> | undefined;

/** SQLite Wasm's `sqlite3` namespace, as `lab/drivers` installs `@sqlite.org/sqlite-wasm`, set up once. */
export function sqliteWasm(): Promise<any> {
  // Its package is ESM alone, so it is imported from the file its "node" export names.
  const require = createRequire(join(DRIVERS, "@sqlite.org", "sqlite-wasm", "package.json"));
  return (sqlite3 ??= import(pathToFileURL(require.resolve("@sqlite.org/sqlite-wasm")).href).then((m) => m.default()));
}

/**
 * An oo1 Database of SQLite Wasm holding a copy of the SQLite file at `file`. In Node it opens no
 * file, so the file's bytes are read into a database in memory, as a browser opens one it was sent.
 * A database in memory cannot be in WAL mode, which Turso's engine leaves a file in: what the WAL
 * holds is moved into the file first, and the copy's header (bytes 18 and 19) marks it a
 * rollback-journal database.
 */
export async function sqliteWasmCopy(file: string): Promise<any> {
  const sqlite3 = await sqliteWasm();
  const own = new DatabaseSync(file);
  own.exec("pragma wal_checkpoint(truncate)");
  own.close();
  const bytes = new Uint8Array(readFileSync(file));
  bytes[18] = bytes[19] = 1;
  const db = new sqlite3.oo1.DB();
  const at = sqlite3.wasm.allocFromTypedArray(bytes);
  const { capi } = sqlite3;
  db.checkRc(capi.sqlite3_deserialize(db.pointer, "main", at, bytes.length, bytes.length, capi.SQLITE_DESERIALIZE_FREEONCLOSE | capi.SQLITE_DESERIALIZE_RESIZEABLE));
  return db;
}

/** Closes every session the tests opened, so that the next analysis connects afresh. */
export async function closeSessions(): Promise<void> {
  const { Session } = await import("../src/analyze.ts");
  for (const session of Session.opened()) await session.close();
}

/** A statement written by hand, as `handWritten` compiles it. */
export type HandWritten = { sql: string; params: string[]; text: string; order: string[]; marks: [number, number][] };

const handWrittenKept = new Map<string, HandWritten>();

/**
 * A statement written by hand with Reylo's placeholders (`:id`), compiled as a build step compiles
 * one, for a query a test defines by hand, which the run time takes as written: the engine's lexer
 * reads its placeholders (the `lex` request, through the one-shot `reylo engine <database> call`,
 * so that a test can define a query at once), and each is written as its database binds it, `$n`
 * on Postgres, numbered once per name by `params` (by default the names in the order they first
 * appear), one `?` per placeholder on MySQL and SQLite, and on ClickHouse as it is written,
 * `{name:Type}`, the one form a statement defined by hand takes there, and on SQL Server, whose
 * driver binds by name, `@p_n`, numbered as on Postgres. `text` is the statement the database
 * receives, `order` the name each value binds, `marks` each placeholder's place in `text`, and
 * `params` the names, which spread into `defineQuery` beside `sql`.
 */
export function handWritten(sql: string, dialect: Dialect, params?: readonly string[]): HandWritten {
  const key = JSON.stringify([sql, dialect, params]);
  const kept = handWrittenKept.get(key);
  if (kept) return kept;
  const binary = nativeBinary();
  const engine = new EngineCore((request) => {
    const run = spawnSync(binary, ["engine", dialect, "call"], { input: request, encoding: "utf8" });
    if (run.status !== 0) throw new Error(`the engine ${binary} exited with ${run.status ?? run.signal}: ${run.stderr}`);
    return run.stdout;
  });
  const lexed = engine.lex(sql, dialect);
  const names = params ?? lexed.params;
  // The engine's offsets are UTF-8 bytes.
  const bytes = Buffer.from(sql, "utf8");
  const at = (offset: number) => bytes.subarray(0, offset).toString("utf8").length;
  let text = "";
  let last = 0;
  const order: string[] = [];
  const marks: [number, number][] = [];
  for (const p of lexed.placeholders) {
    if ((dialect === "postgres" || dialect === "sqlserver") && !names.includes(p.name)) throw new Error(`${JSON.stringify(sql)}: its placeholder for ${p.name} is not one of ${JSON.stringify(names)}`);
    text += sql.slice(last, at(p.start));
    const own = sql.slice(at(p.start), at(p.end));
    if (dialect === "clickhouse" && !own.startsWith("{")) throw new Error(`${JSON.stringify(sql)}: a ClickHouse statement defined by hand is sent as written, so its placeholder for ${p.name} is written {${p.name}:Type}`);
    const written = dialect === "clickhouse" ? own : dialect === "postgres" ? `$${names.indexOf(p.name) + 1}` : dialect === "sqlserver" ? `@p_${names.indexOf(p.name) + 1}` : "?";
    marks.push([text.length, text.length + written.length]);
    text += written;
    order.push(p.name);
    last = at(p.end);
  }
  text += sql.slice(last);
  const compiled = { sql, params: [...names], text, order: dialect === "mysql" || dialect === "sqlite" ? order : [...names], marks };
  handWrittenKept.set(key, compiled);
  return compiled;
}

/** Rows as plain objects, to compare with literals. */
export const plain = (rows: readonly object[]) => [...rows].map((r) => ({ ...r }));

/** What the server counts, read until it is `want`, for up to three seconds: a query it was told to stop, or a connection that closed, is still there for a moment. */
export const until = async (count: () => Promise<number>, want: number): Promise<number> => {
  for (let i = 0; i < 60 && (await count()) !== want; i++) await new Promise((resolve) => setTimeout(resolve, 50));
  return count();
};

/** A database of a test's own on the test Postgres, its URL, and a postgres.js client of it with `setup` run first. */
export async function postgresDatabase(prefix: string, setup?: string) {
  const postgres = driver("postgres");
  const admin = postgres(PG!, { max: 1, onnotice: () => {} });
  const name = `${prefix}_${process.pid}`;
  await admin.unsafe(`drop database if exists ${name} with (force)`);
  await admin.unsafe(`create database ${name}`);
  const url = new URL(PG!);
  url.pathname = `/${name}`;
  const sql = postgres(url.href, { max: 1, onnotice: () => {} });
  const drop = async (force = false) => {
    try {
      await sql.end();
      // pg's Pool.end() can resolve before its clients disconnect. Let Postgres wait for them:
      // forcing the drop sends a closing client 57P01, which the pool raises as an error.
      await admin.unsafe(`drop database if exists ${name}${force ? " with (force)" : ""}`);
    } finally {
      await admin.end();
    }
  };
  if (setup) {
    try {
      await sql.unsafe(setup).simple();
    } catch (e) {
      // A setup that fails drops the database and closes both connections, which would otherwise keep the test's process alive.
      await drop();
      throw e;
    }
  }
  // Only force a drop where the test leaves a session open on purpose, as analyze() does between calls.
  return { url: url.href, sql, drop: () => drop(), forceDrop: () => drop(true) };
}

/**
 * Each message of a stream of Postgres's protocol, by its type, with its bytes, as its bytes arrive in pieces of
 * any size. A client's stream opens with its startup message, which has no type: `each` gets 0 for it.
 */
export function postgresMessages(client: boolean, each: (type: number, message: Buffer) => void): (bytes: Buffer) => void {
  let buffered = Buffer.alloc(0);
  let startup = client;
  return (bytes) => {
    buffered = Buffer.concat([buffered, bytes]);
    for (;;) {
      const at = startup ? 0 : 1;
      if (buffered.length < at + 4) return;
      const length = buffered.readInt32BE(at);
      if (buffered.length < at + length) return;
      each(startup ? 0 : buffered[0]!, buffered.subarray(0, at + length));
      buffered = buffered.subarray(at + length);
      startup = false;
    }
  };
}

type Requests = (string[] | null)[];

/**
 * Count round trips from here on each connection: the first request, then each sent with none unanswered.
 * An earlier request can still be waiting for ReadyForQuery (null) when the first goes out: the client can
 * act on an error before that arrives. Its answer belongs to the earlier request, not the first one counted.
 */
export function measureTrips(events: Requests[]): () => number {
  const from = events.map((stream) => stream.length);
  return () => {
    let trips = 0;
    for (const [connection, stream] of events.entries()) {
      let unanswered = 0;
      let first = true;
      for (const [at, request] of stream.entries()) {
        if (request === null) {
          unanswered--;
          continue;
        }
        if (at >= (from[connection] ?? 0)) {
          if (first || unanswered === 0) trips++;
          first = false;
        }
        unanswered++;
      }
    }
    return trips;
  };
}

/**
 * A proxy in front of the TCP server `url` names, which keeps what its clients send, to count the statements in
 * it, and counts the round trips they waited on (`measureTrips`).
 * Every request is answered with one ReadyForQuery: the startup, a simple query and the extended protocol's Sync.
 * It passes each message on whole and in its order, as `alter` gives it back where there is one, once it has, and keeps the text of each simple
 * query, in the order they were sent, and how many connections were made through it. Once `cut`, it closes every
 * connection, and each later one as it is made, as a server that went away would; while `refuse`d, it closes each
 * connection as it is made, and keeps those made before. Its clients connect with
 * `sslmode=disable`, so that each stream opens with the startup message and nothing on it is encrypted. `most`
 * says how many statements matching a pattern waited on the server at once at most: each parsed in a request sent
 * and not yet answered, a statement's Parse going with the request that ends it.
 */
export async function recording(url: string, alter?: (type: number, message: Buffer) => Buffer | Promise<Buffer>): Promise<{ url: string; count: (text: string) => number; measureTrips: () => () => number; queries: () => string[]; opened: () => number; most: (pattern: RegExp) => number; cut: () => void; refuse: (refusing: boolean) => void; close: () => void }> {
  const { hostname, port } = new URL(url);
  let sent = "";
  let opened = 0;
  let cut = false;
  let refusing = false;
  const queries: string[] = [];
  // Each connection's requests, by the statements each parsed, and a null for each answer.
  const events: Requests[] = [];
  const sockets = new Set<Socket>();
  const server = createServer((client) => {
    opened++;
    if (cut || refusing) return void client.destroy();
    const upstream = connect(Number(port), hostname);
    for (const socket of [client, upstream]) {
      sockets.add(socket);
      socket.on("error", () => {});
      socket.on("close", () => {
        client.destroy();
        upstream.destroy();
      });
    }
    let parsed: string[] = [];
    const asks: Requests = [];
    events.push(asks);
    let passing = Promise.resolve();
    const asked = postgresMessages(true, (type, message) => {
      passing = passing.then(async () => {
        const passed = (await alter?.(type, message)) ?? message;
        if (cut) return;
        sent += passed.toString("latin1");
        upstream.write(passed);
        // A simple query's text, which ends in a zero byte.
        if (type === 0x51) queries.push(passed.subarray(5, passed.length - 1).toString("utf8"));
        // A Parse ('P'): the statement's name, then its text, each ending in a zero byte.
        if (type === 0x50) {
          const name = passed.indexOf(0, 5);
          parsed.push(passed.subarray(name + 1, passed.indexOf(0, name + 1)).toString("utf8"));
        }
        // The startup, a simple query ('Q') and a Sync ('S') each ask for a ReadyForQuery.
        if (type !== 0 && type !== 0x51 && type !== 0x53) return;
        asks.push(parsed);
        parsed = [];
      });
    });
    const answered = postgresMessages(false, (type) => {
      if (type !== 0x5a) return;
      asks.push(null);
    });
    client.on("data", asked);
    upstream.on("data", (bytes: Buffer) => {
      answered(bytes);
      client.write(bytes);
    });
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const at = new URL(url);
  at.hostname = "127.0.0.1";
  at.port = String((server.address() as AddressInfo).port);
  return {
    url: at.href,
    count: (text) => sent.split(text).length - 1,
    measureTrips: () => measureTrips(events),
    queries: () => [...queries],
    opened: () => opened,
    most: (pattern) => {
      let most = 0;
      for (const asked of events) {
        // Postgres answers a connection's requests in order.
        const waiting: number[] = [];
        let now = 0;
        for (const statements of asked) {
          if (statements === null) {
            now -= waiting.shift() ?? 0;
            continue;
          }
          const matching = statements.filter((text) => pattern.test(text)).length;
          waiting.push(matching);
          now += matching;
          most = Math.max(most, now);
        }
      }
      return most;
    },
    cut: () => {
      cut = true;
      for (const socket of sockets) socket.destroy();
    },
    refuse: (on) => {
      refusing = on;
    },
    close: () => {
      for (const socket of sockets) socket.destroy();
      server.close();
    },
  };
}

/** A database of a test's own on the test MySQL, its URL, and a mysql2 connection to it as the driver connects by default, with `setup` run first. */
export async function mysqlDatabase(prefix: string, setup?: string) {
  const mysql = driver("mysql2/promise");
  const u = new URL(MYSQL!);
  const connect = (database?: string, multipleStatements = false) => mysql.createConnection({ host: u.hostname, port: Number(u.port), user: decodeURIComponent(u.username) || "root", password: decodeURIComponent(u.password), database, multipleStatements });
  const admin = await connect();
  const name = `${prefix}_${process.pid}`;
  await admin.query(`drop database if exists ${name}`);
  await admin.query(`create database ${name}`);
  const url = new URL(MYSQL!);
  url.pathname = `/${name}`;
  if (setup) {
    const setter = await connect(name, true);
    try {
      await setter.query(setup);
    } catch (e) {
      // A setup that fails drops the database and closes both connections, which would otherwise keep the test's process alive.
      await setter.end();
      await admin.query(`drop database if exists ${name}`);
      await admin.end();
      throw e;
    }
    await setter.end();
  }
  const db = await connect(name);
  return {
    url: url.href,
    db,
    rows: async (sql: string) => plain((await db.query(sql))[0]),
    async drop() {
      await db.end();
      await admin.query(`drop database if exists ${name}`);
      await admin.end();
    },
  };
}

/** The `mssql` configuration of the SQL Server `url` names (`sqlserver://user:password@host:port/database?encrypt=true&trustServerCertificate=true`), on `database`, with `options` beside its TLS settings. */
export function mssqlConfig(url: string, database: string, options: Record<string, unknown> = {}) {
  const u = new URL(url);
  return {
    server: u.hostname,
    port: Number(u.port || 1433),
    user: decodeURIComponent(u.username),
    password: decodeURIComponent(u.password),
    database,
    options: { encrypt: u.searchParams.get("encrypt") !== "false", trustServerCertificate: u.searchParams.get("trustServerCertificate") === "true", ...options },
  };
}

/** A database of a test's own on the test SQL Server, its URL, and an `mssql` pool of it with `options` (the driver's, such as `decimalAsString`), with `setup` run first, batch by batch as its `GO` lines part it. */
export async function sqlserverDatabase(prefix: string, setup?: string, options: Record<string, unknown> = {}, collation?: string) {
  const mssql = driver("mssql");
  const admin = await new mssql.ConnectionPool(mssqlConfig(SQLSERVER!, "master")).connect();
  const name = `${prefix}_${process.pid}`;
  const drop = `if db_id(N'${name}') is not null begin alter database [${name}] set single_user with rollback immediate; drop database [${name}]; end`;
  await admin.request().batch(drop);
  await admin.request().batch(`create database [${name}]${collation ? ` collate ${collation}` : ""}`);
  const pool = await new mssql.ConnectionPool(mssqlConfig(SQLSERVER!, name, options)).connect();
  for (const batch of (setup ?? "").split(/^\s*go\s*$/im)) if (batch.trim()) await pool.request().batch(batch);
  const url = new URL(SQLSERVER!);
  url.pathname = `/${name}`;
  let madeLogin = false;
  return {
    url: url.href,
    pool,
    mssql,
    /** A login and user of this test alone, removed with its database. */
    async login(password: string) {
      await admin.request().batch(`create login [${name}] with password = N'${password.replaceAll("'", "''")}'`);
      madeLogin = true;
      await pool.request().batch(`create user [${name}] for login [${name}]`);
      return name;
    },
    /** Another pool of the database, with other options. */
    connect: (other: Record<string, unknown>) => new mssql.ConnectionPool(mssqlConfig(SQLSERVER!, name, other)).connect(),
    async drop() {
      try {
        await pool.close();
        // SINGLE_USER disconnects the database's remaining readers. A list
        // of session ids can already be stale by the time a KILL runs.
        await admin.request().batch(drop);
        if (madeLogin) await admin.request().batch(`drop login [${name}]`);
      } finally {
        await admin.close();
      }
    },
  };
}

/**
 * An account of a test's own on the test MySQL, granted `databases` alone, with the URL of each of them for it. MySQL's schema fingerprint reads every database the session's account may reach, so a test that needs it to hold still runs its sessions as such an account: the databases other tests make and drop meanwhile are out of its sight.
 */
export async function mysqlAccount(admin: { query(sql: string): Promise<unknown> }, user: string, databases: string[]) {
  await admin.query(`drop user if exists '${user}'@'%'`);
  await admin.query(`create user '${user}'@'%'`);
  try {
    // A `_` in a granted database's name matches any character, unless escaped.
    for (const database of databases) await admin.query(`grant all on \`${database.replaceAll("_", "\\_")}\`.* to '${user}'@'%'`);
  } catch (e) {
    await admin.query(`drop user if exists '${user}'@'%'`);
    throw e;
  }
  return {
    url(database: string) {
      const url = new URL(MYSQL!);
      url.username = user;
      url.password = "";
      url.pathname = `/${database}`;
      return url.href;
    },
    drop: () => admin.query(`drop user if exists '${user}'@'%'`),
  };
}

/** A database of a test's own on the test ClickHouse, the URL a project names it by, the address of its HTTP interface, which a client takes, and a client of `@clickhouse/client` on it, with each statement of `setup` run first, a `;` at a line's end between two. */
export async function clickhouseDatabase(prefix: string, setup?: string) {
  const { createClient } = driver("@clickhouse/client");
  const admin = createClient({ url: CLICKHOUSE! });
  const name = `${prefix}_${process.pid}`;
  await admin.command({ query: `DROP DATABASE IF EXISTS ${name}` });
  await admin.command({ query: `CREATE DATABASE ${name}` });
  const url = new URL(CLICKHOUSE!);
  url.pathname = `/${name}`;
  const client = createClient({ url: url.href });
  for (const statement of (setup ?? "").split(/;[ \t]*$/m)) if (statement.trim()) await client.command({ query: statement });
  return {
    url: `clickhouse+${url.href}`,
    address: url.href,
    client,
    /** Another client of the database, with `options` beside its URL. */
    connect: (options: Record<string, unknown>) => createClient({ url: url.href, ...options }),
    async drop() {
      await client.close();
      await admin.command({ query: `DROP DATABASE IF EXISTS ${name}` });
      await admin.close();
    },
  };
}

/**
 * An account of a test's own on the test ClickHouse, granted `database` alone, with that database's URL for it. ClickHouse's schema fingerprint reads every database the session's account may reach, so a test that needs it to hold still runs its sessions as such an account, as {@link mysqlAccount}'s do. `system.dictionaries`, which the fingerprint reads, takes a grant of its own, and lists the dictionaries of the granted databases alone.
 */
export async function clickhouseAccount(admin: { command(of: { query: string }): Promise<unknown> }, user: string, database: string) {
  const drop = () => admin.command({ query: `DROP USER IF EXISTS ${user}` });
  await drop();
  await admin.command({ query: `CREATE USER ${user} IDENTIFIED BY 'reylo'` });
  try {
    await admin.command({ query: `GRANT ALL ON ${database}.* TO ${user}` });
    await admin.command({ query: `GRANT SELECT ON system.dictionaries TO ${user}` });
  } catch (e) {
    await drop();
    throw e;
  }
  const url = new URL(CLICKHOUSE!);
  url.username = user;
  url.password = "reylo";
  url.pathname = `/${database}`;
  return { url: `clickhouse+${url.href}`, drop };
}

/** A diagnostic the content mapper reports. */
export type Diagnostic = { messageText: string; start: number; length: number; code: number };

/** The declaration the content mapper writes for each file of `files` (name to content), which it must write with no diagnostic. */
export async function declarations(root: string, files: Record<string, string>): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const [name, { text, diagnostics }] of Object.entries(await transform(root, files))) {
    if (diagnostics.length) throw new Error(`${name}: ${JSON.stringify(diagnostics)}`);
    out[name] = text;
  }
  return out;
}

/** What the content mapper answers for each file of `files` (name to content) in the project at `root`, through its own JSON-RPC process, as the type check runs it: the declaration and its diagnostics. */
export async function transform(root: string, files: Record<string, string>): Promise<Record<string, { text: string; diagnostics: Diagnostic[] }>> {
  const child = spawn(process.execPath, [MAPPER], { cwd: root, stdio: ["pipe", "pipe", "pipe"] });
  child.stderr.pipe(process.stderr);
  const server = rpc("the content mapper", child);
  try {
    await server.request("initialize", { protocolVersion: 1 });
    await server.request("openProject", { projectHandle: "p", configFileName: join(root, "tsconfig.json"), options: {} });
    const out: Record<string, { text: string; diagnostics: Diagnostic[] }> = {};
    for (const [name, content] of Object.entries(files)) {
      const result = await server.request("transform", { fileName: join(root, name), content, projectHandle: "p" });
      out[name] = { text: result.text, diagnostics: reportedDiagnostics(result) };
    }
    await server.request("closeProject", { projectHandle: "p" });
    for (const [name, content] of Object.entries(files)) sameTypescript(root, name, content, out[name]!.text);
    return out;
  } finally {
    await server.end();
  }
}

/**
 * Holds `reylo analyze --format typescript`, the binary's port of the content mapper's renderer, to
 * the module the content mapper wrote for a `.sql` file: its Params, and what `.run()` resolves to.
 * Run where the content mapper reads the project, from `root`, with the file's text on standard
 * input; a statement whose database the binary cannot reach is not compared.
 */
function sameTypescript(root: string, name: string, content: string, module: string): void {
  if (!name.endsWith(".sql")) return;
  const expected = typescriptOfModule(module);
  if (expected === undefined) return;
  const run = spawnSync(nativeBinary(), ["analyze", "--format", "typescript", "-"], { cwd: root, input: content, encoding: "utf8" });
  if (run.status !== 0 && run.status !== 1) return;
  if (run.stdout !== expected) throw new Error(`reylo analyze --format typescript prints ${name} otherwise than the content mapper declares it:\n--- content mapper\n${expected}--- reylo analyze\n${run.stdout}`);
}

/**
 * TypeScript's language server for the project at `root`, over stdio with LSP framing, as an editor talks to it, with `settings` as each section it asks for.
 *
 * `initialize` declares that the client registers file watchers, as an editor does, so the server registers its watchers with the client and starts none of its own. The client only records those registrations and sends no `workspace/didChangeWatchedFiles`, so a test that edits a file on disk tells the server itself. The server's own watcher, which it starts on Windows and macOS for a client that cannot watch, can leave `shutdown` unanswered on Windows, its close stuck cancelling a directory read; on Linux the server has none, so every platform runs the same.
 */
export function languageServer(root: string, settings: object | null = null) {
  const child = spawn(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "--lsp", "--stdio"], { cwd: root, stdio: ["pipe", "pipe", "pipe"] });
  // The methods the server has registered with the client: `workspace/didChangeWatchedFiles` for the files it watches.
  const registered = new Set<string>();
  // The file watchers it has asked the client for, by registration, as an editor holds them.
  const watchers = new Map<string, { globPattern: string | { baseUri: string | { uri: string }; pattern: string } }[]>();
  // A request from the server (registerCapability, workspace/configuration) is answered as a client that has nothing to add but `settings`.
  const answer = (method: string, params: any) => {
    if (method === "client/registerCapability") for (const registration of params.registrations) {
      registered.add(registration.method);
      if (registration.method === "workspace/didChangeWatchedFiles") watchers.set(registration.id, registration.registerOptions?.watchers ?? []);
    }
    if (method === "client/unregisterCapability") for (const registration of params.unregisterations ?? params.unregistrations ?? []) watchers.delete(registration.id);
    return method === "workspace/configuration" ? params.items.map(() => settings) : null;
  };
  const server = rpc("the language server", child, { answer, errors: "result" });
  const request = (method: string, params: any) => {
    if (method !== "initialize") return server.request(method, params);
    const capabilities = params.capabilities ?? {};
    return server.request(method, { ...params, capabilities: { ...capabilities, workspace: { ...capabilities.workspace, didChangeWatchedFiles: { dynamicRegistration: true } } } });
  };
  // The child ends whatever shutdown does, and one that has already failed a request is ended without
  // a shutdown that would only fail too, in place of the failure that says why.
  const close = async () => {
    try {
      if (!server.failed()) {
        await server.request("shutdown", undefined);
        server.notify("exit", undefined);
      }
    } finally {
      await server.end();
    }
  };
  return { request, notify: server.notify, close, watchesThroughClient: () => registered.has("workspace/didChangeWatchedFiles"), watchers: () => [...watchers.values()].flat() };
}

/**
 * A JSON-RPC client over a child's stdio with LSP framing, which answers the child's own requests
 * with `answer`, and gives an error the child answers as the request's failure, or with `errors` at
 * "result" as its result, which a language server's error leaves undefined. A request the child
 * leaves unanswered fails rather than waits: when the child exits first, and when no answer comes within `timeout` ms, either way naming the method and the last of
 * what the child wrote on stderr, so a test that loses its server fails with the reason instead of
 * holding the run until its job's timeout.
 */
export function rpc(
  name: string,
  child: ChildProcessWithoutNullStreams,
  { answer = () => null, errors = "reject", timeout = 120_000 }: { answer?: (method: string, params: unknown) => unknown; errors?: "reject" | "result"; timeout?: number } = {},
) {
  const pending = new Map<number, { method: string; resolve: (result: any) => void; reject: (error: Error) => void; timer: NodeJS.Timeout }>();
  let stderr = "";
  child.stderr.on("data", (chunk: Buffer) => {
    stderr = (stderr + chunk.toString("utf8")).slice(-4000);
  });
  let failed = false;
  const failure = (what: string) => {
    failed = true;
    return new Error(`${name} ${what}${stderr.trim() ? `; its stderr ended:\n${stderr.trim()}` : ""}`);
  };
  const settle = (id: number, outcome: (entry: { resolve: (result: any) => void; reject: (error: Error) => void }) => void) => {
    const entry = pending.get(id);
    if (!entry) return;
    pending.delete(id);
    clearTimeout(entry.timer);
    outcome(entry);
  };
  let exited = false;
  // "close" rather than "exit", so that what the child wrote on stderr has all been read.
  child.once("close", (code, signal) => {
    exited = true;
    for (const [id, { method }] of pending) settle(id, ({ reject }) => reject(failure(`exited (${signal ?? `code ${code}`}) before it answered ${method}`)));
  });
  const write = (message: object) => {
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }), "utf8");
    child.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    child.stdin.write(body);
  };
  let buffer = Buffer.alloc(0);
  child.stdout.on("data", (chunk: Buffer) => {
    buffer = Buffer.concat([buffer, chunk]);
    for (;;) {
      const end = buffer.indexOf("\r\n\r\n");
      if (end === -1) return;
      const length = Number(/Content-Length:\s*(\d+)/i.exec(buffer.subarray(0, end).toString("ascii"))![1]);
      if (buffer.length < end + 4 + length) return;
      const message = JSON.parse(buffer.subarray(end + 4, end + 4 + length).toString("utf8"));
      buffer = buffer.subarray(end + 4 + length);
      if (message.method && message.id !== undefined) write({ id: message.id, result: answer(message.method, message.params) });
      else if (message.id !== undefined) settle(message.id, ({ resolve, reject }) => (message.error && errors === "reject" ? reject(new Error(message.error.message)) : resolve(message.result)));
    }
  });
  let id = 0;
  const request = (method: string, params: unknown) =>
    new Promise<any>((resolve, reject) => {
      if (exited) return reject(failure(`had exited before ${method} was sent`));
      const sent = ++id;
      const timer = setTimeout(() => settle(sent, ({ reject }) => reject(failure(`answered no ${method} within ${timeout} ms`))), timeout);
      pending.set(sent, { method, resolve, reject, timer });
      write({ id: sent, method, params });
    });
  const notify = (method: string, params: unknown) => write({ method, params });
  // Ends the child: its stdin closed, and killed if it hasn't exited within ten seconds, or `timeout` where that is shorter.
  const end = async () => {
    child.stdin.end();
    if (exited) return;
    const kill = setTimeout(() => child.kill(), Math.min(timeout, 10_000));
    await new Promise((resolve) => child.once("close", resolve));
    clearTimeout(kill);
  };
  return { request, notify, end, failed: () => failed };
}

/** A workspace whose database package, packages/db, owns the migrations, beside an app, apps/migrator, that runs them. */
export function workspace() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-workspace-migrations-")));
  const db = join(root, "packages", "db");
  const app = join(root, "apps", "migrator");
  mkdirSync(join(db, "reylo", "migrations"), { recursive: true });
  mkdirSync(app, { recursive: true });
  writeFileSync(join(root, "package.json"), `{ "private": true }`);
  writeFileSync(join(db, "package.json"), `{ "name": "@acme/db", "type": "module" }`);
  writeFileSync(join(db, ".reylo.yaml"), "direct_url: file:./dev.sqlite\n");
  writeFileSync(join(db, "reylo", "migrations", "init.sql"), "create table users (id integer primary key);\n");
  writeFileSync(join(app, "package.json"), `{ "name": "@acme/migrator", "type": "module" }`);
  return { root, db, app };
}
