// reylo/mysql: Reylo's own MySQL driver, which is a mysql2 pool with Reylo's methods and a tag.
// Everything mysql2's promise pool does, it does unchanged: `import { createPool } from
// "mysql2/promise"` may become `import { Database as createPool } from "reylo/mysql"`.
import { createConnection, createPool, type Pool, type PoolConnection, type PoolOptions } from "mysql2/promise";
import { adapt, between, type Kind } from "./adapter.ts";
import type { RunArgs, Runner, RunOptions } from "./adapter-types.ts";
import type { Pieces } from "./piece.ts";
import type { Query } from "./query.ts";
import type { AbortSignal, AnyClient, Marks } from "./definition.ts";
import { asPrepared, castMysql2, MYSQL2, mysql2 as driver, refusesPrepares, WRITTEN } from "./drivers-mysql.ts";
import { checkUrl, databaseUrl, held, openedWith, unreadable, IDLE_SECONDS, lazy } from "./lazy.ts";
import { lost, patient, steady } from "./lost.ts";
import { ownMethods } from "./own-methods.ts";
import { checkedOut } from "./cancel.ts";
import { givingBack, lendTurn, Scope, scopeOf, type Call, type Lend } from "./scope.ts";
import { mysql2Kind } from "./mysql-kind.ts";
import { mysql2Text, onMysql2Text, placeholders } from "./mysql-text.ts";
import { Choosing, replicated, WAIT_MS, type Progress } from "./replicas.ts";
import { loggerOf, type Log, type Logger } from "./log.ts";
import { streamMysql } from "./stream-mysql.ts";
import type { RunsStandard } from "./standard-query.ts";
import { transactions, Watch, type Ends, type Given, type Halt, type Held, type Retries, type TransactionOptions } from "./transactions.ts";
import { callable, Helper, isTemplate, Pending, write, type Helpers, type How, type Piece, type Rows, type Written } from "./tag.ts";

/** mysql2's pool options, under its own names, and Reylo's. */
export type Options = PoolOptions & {
  /** The URLs of read replicas: a query Reylo knows only reads runs on one of them, in turn, unless it is in a transaction. */
  readonly replicas?: readonly (string | undefined)[] | undefined;
  /** `true` to read a replica without asking whether it holds every write that has committed. */
  readonly staleReads?: boolean | undefined;
  /** `true` to print each statement with its values and how long it took, or a function to be given them. */
  readonly log?: Log | undefined;
};

/** What a statement written in place resolves to: its rows as mysql2 reads them. */
export type Result<Row = Record<string, unknown>> = Rows<Row> & {
  /** The AUTO_INCREMENT value an insert made first, or 0. */
  readonly insertId: number;
};

/** A statement written in place, which runs once it is awaited. */
export interface Statement<T extends readonly unknown[] = Record<string, unknown>[]> extends Promise<Result<T[number]>> {
  /** Each row as a list of its values, in the order the statement selects them. */
  values(): Statement<unknown[][]>;
  /** Stops the statement on the server when `signal` aborts, and rejects with its reason. */
  signal(signal: AbortSignal | undefined): this;
  /** Runs the statement now, without waiting for it to be awaited. */
  execute(): this;
}

interface Tag extends Helpers {
  /** A statement written in place, each value bound as a parameter. It runs when it is awaited, and inside another one it is a piece of it. */
  <T extends readonly unknown[] = Record<string, unknown>[]>(strings: TemplateStringsArray, ...values: readonly unknown[]): Statement<T>;
}

export type { TransactionOptions };

/** What runs statements and queries: a transaction, and the client itself too, so that a function which takes one takes either. */
export interface Transaction extends Tag, Runner<"mysql">, RunsStandard<"mysql"> {
  run: RunsStandard<"mysql">["run"] & Runner<"mysql">["run"];
  /** The rows of a query that only reads, or of a statement written in place, one at a time. The connection goes back after the last row, a `break` or an error. In a transaction nothing else runs until then, since MySQL sends one result at a time. */
  stream<Params, Row>(query: Query<Params, Row, "many", "mysql", any>, ...args: RunArgs<Params>): AsyncIterable<Row>;
  stream<T extends readonly unknown[]>(statement: Statement<T>, options?: RunOptions): AsyncIterable<T[number]>;
  /** Runs `f` in a transaction: it commits when `f` returns, and rolls back when it throws. Inside a transaction it opens one within it, on a savepoint. */
  transaction<const T>(f: (tx: Tx) => Promise<T>): Promise<Given<T>>;
  transaction<const T>(options: TransactionOptions & Retries, f: (tx: Tx) => Promise<T>): Promise<Given<T>>;
  /** Opens a transaction to end by hand: `await using tx = await sql.transaction()` rolls it back where its scope is left without `tx.commit()`. */
  transaction(options?: TransactionOptions): Promise<Tx & Held>;
}
/** A transaction as it is handed out: its mysql2 connection, with Reylo's methods. */
type Tx = Transaction & Omit<PoolConnection, "commit" | "rollback">;
/** Reylo's MySQL client: a mysql2 pool, with `run`, `try`, `transaction` and the tag. */
export type Database = Transaction & Pool & {
  /** Takes a connection out of the pool, for what one keeps between statements. `using` gives it back. */
  reserve(): Promise<Transaction & PoolConnection & Ends>;
  /** Closes every connection, once what runs on it has ended. */
  close(): Promise<void>;
};

const quote = (name: string) => `\`${name.replaceAll("`", "``")}\``;

type Connect = () => Promise<AnyClient>;
/** What a client knows of its server. */
type Server = {
  /** Whether the app's options let a text hold several statements, which no prepared one can. */
  readonly several: boolean;
  /** Whether the server has refused to prepare any statement, as Cloudflare Hyperdrive does: from then on each value goes into its statement's text. */
  texts: boolean;
};
/** How to reach the server each connection is on, since a stop goes to that one: a replica's connection has an id that on the primary is another client's. */
const reach = /* @__PURE__ */ new WeakMap<object, Connect>();
/** Which server a connection is on and what it calls the connection, asked once of each. */
const ids = /* @__PURE__ */ new WeakMap<object, Promise<string[]>>();
const HERE = "select @@server_id as server, @@hostname as host, @@port as port, connection_id() as id";
const idOf = (on: AnyClient): Promise<string[]> => {
  const core = on["connection"] ?? on;
  let id = ids.get(core);
  if (!id) ids.set(core, (id = on["query"](HERE).then(([[row]]: any) => [row.server, row.host, row.port, row.id].map(String))));
  return id!;
};
/** Closes a connection, and fails what waits on it, which mysql2's destroy() never tells. */
const drop = (on: AnyClient): void => void (on["connection"] ?? on)["stream"].destroy(Object.assign(new Error("Connection lost: Reylo closed the connection."), { code: "PROTOCOL_CONNECTION_LOST" }));
/**
 * Has the server stop what a connection runs: mysql2 has no way to, so another connection asks. That
 * connection may reach another server, behind a balancer, and a proxy names a connection by an id of
 * its own, so nothing is stopped but where both agree on the server and the id. Else the connection
 * is closed.
 */
async function kill(on: AnyClient): Promise<void> {
  try {
    const [server, host, port, id] = await idOf(on), connect = reach.get(on["connection"] ?? on);
    if (!connect || id !== String(on["threadId"])) throw new Error("a proxy's connection");
    const other = await connect();
    try {
      const at = await idOf(other);
      if (at[0] !== server || at[1] !== host || at[2] !== port) throw new Error("another server");
      await other["query"](`kill query ${Number(id)}`);
    } finally {
      await other["end"]();
    }
  } catch {
    drop(on);
  }
}
/** Calls `f` once: when the connection is gone, or by what this gives. */
function whenGone(on: AnyClient, f: () => void): () => void {
  const core: AnyClient = on["connection"], gone = () => void (core["off"]("end", gone)["off"]("error", gone), f());
  core["on"]("end", gone)["on"]("error", gone);
  return gone;
}
/** A connection of the pool's, waited for no longer than `signal` lasts. */
const lease = (pool: AnyClient, signal: AbortSignal | undefined): Promise<AnyClient> => checkedOut<AnyClient>(pool["getConnection"](), signal, (c) => c["release"]());
/** Runs `f` on a connection of its own, or on `c` where it is one, and has the server stop what it runs there when `signal` aborts. */
async function stoppable<T>(c: AnyClient, signal: AbortSignal, f: (on: AnyClient) => Promise<T>): Promise<T> {
  if (signal.aborted) throw signal.reason;
  const lent = typeof c["getConnection"] === "function", on: AnyClient = lent ? await lease(c, signal) : c;
  let asked: Promise<unknown> | undefined;
  const stop = () => void (asked = kill(on));
  try {
    await idOf(on);
    if (signal.aborted) throw signal.reason;
    signal.addEventListener("abort", stop, { once: true });
    return await f(on);
  } catch (error) {
    // ER_QUERY_INTERRUPTED, or the connection closed under it.
    throw signal.aborted && ((error as { errno?: number })?.errno === 1317 || lost(error)) ? signal.reason : error;
  } finally {
    signal.removeEventListener("abort", stop);
    // The stop names the connection and not the statement, so nothing else runs there until it has landed.
    await asked;
    if (lent) on["release"]();
  }
}

const written = (piece: Pieces) => write(piece, quote);

/** A statement written in place, on a pool or a connection. */
async function send(c: AnyClient, statement: Piece, { values: asValues, signal }: How, server: Server): Promise<Result> {
  if (signal) return stoppable(c, signal, (on) => send(on, statement, asValues ? { values: true } : {}, server));
  const [rows, fields] = await answer(c, write(statement, quote), asValues ? { rowsAsArray: true } : {}, server);
  return Array.isArray(rows) ? result(rows, rows.length, 0, fields) : result([], rows?.affectedRows ?? 0, rows?.insertId ?? 0, fields);
}
/** The statements MySQL has said it prepares none of (ER_UNSUPPORTED_PS), such as `use app`. */
const plain = /* @__PURE__ */ new Set<string>();
/** What mysql2 answers a statement: prepared, so that the server never reads a value as SQL, and so that a number comes whole where its text would round it. */
async function answer(c: AnyClient, { text, values, marks }: Pick<Written, "text" | "values"> & { readonly marks: Written["marks"] | (() => Marks) }, options: object, server: Server): Promise<any> {
  const how = { sql: text, ...options };
  if (!values.length && (server.several || server.texts || plain.has(text))) return c["query"](how);
  if (!server.texts) {
    try {
      return await c["execute"](asPrepared(how, values), values);
    } catch (error: any) {
      // As it was written.
      if (error?.sql) error.sql = text;
      // Refused before anything ran, but for a procedure, which may have run into it.
      if (refusesPrepares(error)) server.texts = true;
      else if (values.length || !unsupported(error) || /^\s*call\b/i.test(text)) throw error;
      else if (plain.size < 1000) plain.add(text);
    }
    if (!values.length) return c["query"](how);
  }
  return onMysql2Text(c, text, typeof marks === "function" ? marks() : marks, values, options);
}
const unsupported = (error: unknown) => (error as { errno?: number })?.errno === 1295;

const RESULT = /* @__PURE__ */ Symbol("result");
/** The rows' own members, on a prototype between them and Array's, since defining them on each result costs more than a row does. */
const Members = /* @__PURE__ */ (() => Object.create(Array.prototype, {
  count: { get(this: any) { return this[RESULT][0]; } },
  insertId: { get(this: any) { return this[RESULT][1]; } },
  columns: { get(this: any) { return (Array.isArray(this[RESULT][2]) ? this[RESULT][2] : []).map((f: any) => ({ name: f?.name, type: f?.columnType, table: f?.table || null })); } },
}))();
const result = (rows: unknown[], count: number, insertId: number, fields: unknown): Result => Object.defineProperty(Object.setPrototypeOf(rows, Members), RESULT, { value: [count, insertId, fields] });

const tagOn = (call: Call, server: Server, watch?: Watch) => (first: any, ...rest: any[]) => {
  if (!isTemplate(first)) return new Helper(first, rest);
  const statement = new Pending(first, rest, (statement, how) => call((c) => send(c, statement, how, server), undefined, how.signal));
  watch?.add(statement, first, rest);
  return statement;
};
/** What opens or ends a transaction, or locks a table, on the connection it runs on. */
const OF_A_CONNECTION = /^\s*(?:begin|start\s+transaction|commit|rollback|savepoint|release\s+savepoint|(?:un)?lock\s+tables?)\b/i;
/** The tag of the client itself, whose statements each run on any connection of the pool. */
const tagOfPool = (pool: AnyClient, server: Server, during: <T>(work: Promise<T>) => Promise<T>, taken: <T>(f: () => Promise<T>) => Promise<T>) => {
  const tag = tagOn((f) => taken(() => during(f(pool))), server);
  return (first: any, ...rest: any[]) => {
    if (isTemplate(first) && OF_A_CONNECTION.test(first[0]!)) throw new TypeError("This would run on any one of the client's connections, and be left open there for whoever has it next. Open a transaction with sql.transaction(), or take a connection with sql.reserve().");
    return tag(first, ...rest);
  };
};

/** Hands `log` each command of a new connection of the pool's that carries SQL, once it has settled. */
function listenTo(pool: AnyClient, log: Logger): void {
  pool["pool"].on("connection", (core: AnyClient) => {
    const { addCommand } = core;
    core["addCommand"] = (command: any) => {
      const from = performance.now();
      const { onResult: prepared } = command;
      // A statement the server refuses to prepare never runs, so its refusal is all there is to tell, but for one that then runs unprepared.
      if (typeof command.query === "string" && prepared) command.onResult = (error: unknown, ...rest: unknown[]) => (error && !unsupported(error) && !refusesPrepares(error) && log({ sql: command.options?.[WRITTEN]?.sql ?? command.query, values: [command.options?.values ?? []].flat(), ms: performance.now() - from, error }), prepared.call(command, error, ...rest));
      if (typeof command.sql === "string") {
        const written = (command._queryOptions ?? command._executeOptions)?.[WRITTEN], { sql, values } = written ?? { sql: command.sql, values: [command.parameters ?? command.values ?? []].flat() };
        const settled = (error: any, rows?: any) => {
          // As the app will have it.
          if (written && error?.sql) error.sql = sql;
          log({ sql, values, ms: performance.now() - from, ...(error ? { error } : { rows: Array.isArray(rows) ? rows.length : rows?.affectedRows }) });
        };
        const { onResult } = command;
        if (onResult) command.onResult = (error: unknown, rows: unknown, ...rest: unknown[]) => (settled(error, rows), onResult.call(command, error, rows, ...rest));
        else command.once("end", () => settled(undefined)).once("error", settled);
      }
      return addCommand.call(core, command);
    };
  });
}

/** How a transaction's statement is stopped. */
const halt: Halt = { ready: idOf, stop: kill };
/** The methods of a mysql2 connection that send it something, and those that end a transaction on it. */
const SENDS = /* @__PURE__ */ new Set<PropertyKey>(["query", "execute", "prepare", "ping", "beginTransaction", "commit", "rollback", "changeUser", "reset"]);
/** The methods of a pool that take a connection. */
const TAKES = /* @__PURE__ */ new Set<PropertyKey>(["query", "execute", "getConnection"]);
const ENDS = /* @__PURE__ */ new Set<PropertyKey>(["beginTransaction", "commit", "rollback", "changeUser", "reset", "release", "end"]);
const OPTIONS = ["isolationLevel", "readOnly", "retries", "signal"];
const base = /* @__PURE__ */ mysql2Kind(driver);
/** A query's rows, by a prepared statement where the server takes one. */
const run: (...args: [...Parameters<NonNullable<typeof driver.run>>, server: Server]) => Promise<unknown[]> = async (c, q, bound, server) => {
  if (server.texts) return mysql2Text.run!(c, q, bound) as Promise<unknown[]>;
  try {
    return await (driver.run!(c, q, bound) as Promise<unknown[]>);
  } catch (error) {
    if (!refusesPrepares((error as { cause?: unknown })?.cause)) throw error;
    server.texts = true;
    return mysql2Text.run!(c, q, bound) as Promise<unknown[]>;
  }
};
const kindOf = (server: Server): Kind => ({
  ...base,
  driver: { ...driver, run: async (c, q, bound) => (bound.signal ? ((bound.taken = true), stoppable(c, bound.signal, (on) => run(on, q, { ...bound, signal: undefined }, server))) : run(c, q, bound, server)) },
  async begin(c, f, gone, trying, start = {}) {
    const how = [start.isolationLevel && `isolation level ${start.isolationLevel}`, start.readOnly && "read only"].filter(Boolean).join(", ");
    // Of the connection's next transaction, and refused inside one.
    const set = (on: AnyClient) => on["query"](`set transaction ${how}`);
    if (!how) return base.begin!(c, f, gone, trying);
    if (!base.pool!(c)) return await set(c), base.begin!(c, f, gone, trying);
    const own: AnyClient = await c["getConnection"]();
    let broken = false;
    try {
      await set(own);
      return await between((text) => own["query"](text), ["begin", "commit", "rollback"], () => f(own), gone, () => (broken = true));
    } finally {
      broken ? own["destroy"]() : own["release"]();
    }
  },
  own: ownMethods({
    dress(c, methods, call, scope, nested) {
      const watch = nested ? (scope.watch = new Watch((statement) => Pending.ran(statement))) : undefined;
      const stream = streamMysql(lendTurn(call, scope, halt), written, server);
      return callable(c, tagOn(call, server, watch), transactions({ ...methods, stream }, nested, OPTIONS, halt, scope), (key, method) => {
        if (nested && ENDS.has(key)) return () => { throw new TypeError(`${String(key)}() would end this transaction under it. It commits when its function returns, and rolls back when it throws.`); };
        if (!SENDS.has(key)) return method;
        return (...args) => call(async () => {
          const made = await method(...args);
          // A statement of mysql2's own sends for itself.
          if (key === "prepare") for (const name of ["execute", "close"]) {
            const own = made[name].bind(made);
            made[name] = (...args: any[]) => call(async () => own(...args));
          }
          return made;
        });
      });
    },
    async standard(c, query, input) {
      const values = query.encode(input) as unknown[], options = { ...MYSQL2, decimalNumbers: false, jsonStrings: true, typeCast: castMysql2 };
      const [rows] = await answer(c, { text: query.text, values, marks: () => placeholders(query.text) }, options, server);
      return query.decode(Array.isArray(rows) ? rows : []);
    },
  }),
});

/** The transactions a server has run, by their GTIDs, which count every one only where `gtid_mode` is `ON`: any other lists some, or those from before. */
const progress: Progress = {
  position: async (primary) => (await primary["query"]("select if(@@global.gtid_mode = 'ON', @@global.gtid_executed, '') as at"))[0][0]?.at || undefined,
  reached: async (c, position) => (await c["query"]("select wait_for_executed_gtid_set(?, ?) as late", [position, WAIT_MS / 1000]))[0][0].late === 0,
};

/** Closes a connection nothing has run on for `after` milliseconds, and has one hold no script open meanwhile. mysql2's own closing of them needs a limit below the pool's size, and a timer that keeps the process up. */
function letGo(pool: AnyClient, after: number): void {
  const timers = new WeakMap<object, ReturnType<typeof setTimeout>>();
  pool["pool"]
    .on("acquire", (c: AnyClient) => (clearTimeout(timers.get(c)), c["stream"]?.ref?.()))
    .on("release", (c: AnyClient) => {
      c["stream"]?.unref?.();
      clearTimeout(timers.get(c));
      const timer = setTimeout(() => c["destroy"](), after) as { unref?(): void };
      timer.unref?.();
      timers.set(c, timer as never);
    });
}

/** The settings of a pool alone, which a connection by itself takes none of. */
const POOL = ["waitForConnections", "connectionLimit", "maxIdle", "idleTimeout", "queueLimit", "resetOnRelease", "Promise"];

/** Each `ssl-mode` of MySQL's own, as mysql2's `ssl`. PREFERRED is none, as the type check has it: mysql2 can't fall back once it has asked for TLS. */
const SSL_MODES: Readonly<Record<string, object | undefined>> = {
  DISABLED: undefined, DISABLE: undefined, PREFERRED: undefined, PREFER: undefined,
  REQUIRED: { rejectUnauthorized: false }, REQUIRE: { rejectUnauthorized: false },
  VERIFY_CA: { rejectUnauthorized: true },
  VERIFY_IDENTITY: { rejectUnauthorized: true, verifyIdentity: true }, VERIFY_FULL: { rejectUnauthorized: true, verifyIdentity: true },
};
/** mysql2's own `ssl` in a URL: `true`, JSON, or the name of a profile of its certificates. */
function sslOf(value: string): any {
  const text = value.trim();
  if (text === "" || text === "false" || text === "0") return undefined;
  if (text === "true" || text === "1") return SSL_MODES["VERIFY_IDENTITY"];
  if (!text.startsWith("{")) return text;
  try {
    const ssl = JSON.parse(text);
    // The name the certificate is for is checked with it, as the type check does.
    return { verifyIdentity: ssl.rejectUnauthorized !== false, ...ssl };
  } catch {
    // It may hold a key.
    throw new TypeError("The ssl setting of the URL given to new Database() is not JSON.");
  }
}
/**
 * The settings a URL has that mysql2 reads none of, and so would connect without the TLS they ask
 * for: MySQL's own `ssl-mode` and `socket`, and Prisma's `sslaccept`, read as the type check reads
 * them (engine/native/src/mysql.rs), the last where there are two. A setting of TLS under any other
 * name is refused, where mysql2 would print a warning and connect in plain text.
 */
function settings(url: string): { uri: string; own: PoolOptions } {
  // Node's own error holds the URL, and so its password.
  if (!URL.canParse(url)) throw unreadable();
  const base = url.split("?", 1)[0]!, left = new URLSearchParams(), own: { ssl?: any; socketPath?: string } = {};
  for (const [key, value] of new URLSearchParams(url.slice(base.length))) {
    if (key === "ssl-mode" || key === "sslmode" || key === "ssl_mode") {
      const mode = value.toUpperCase().replaceAll("-", "_");
      if (!Object.hasOwn(SSL_MODES, mode)) throw new TypeError(`ssl-mode=${value} is none of DISABLED, PREFERRED, REQUIRED, VERIFY_CA and VERIFY_IDENTITY.`);
      own.ssl = SSL_MODES[mode];
    } else if (key === "ssl") own.ssl = sslOf(value);
    else if (key === "sslaccept") own.ssl = value === "accept_invalid_certs" ? SSL_MODES["REQUIRED"] : SSL_MODES["VERIFY_IDENTITY"];
    else if (/ssl|tls/i.test(key)) throw new TypeError(`The URL's ${key} is no setting mysql2 or Reylo reads, so the connection would be made without it. Ask for TLS with ssl-mode=REQUIRED, or VERIFY_IDENTITY to check the certificate too. A certificate of your own goes in the ssl option.`);
    else if (key === "socket") own.socketPath = value;
    else left.append(key, value);
  }
  return { uri: left.size ? `${base}?${left}` : base, own };
}

/** Whether the runtime compiles code from text, as mysql2 does to read rows fast. Cloudflare Workers doesn't. */
const evals = (): boolean => {
  try {
    return !!new Function("return true");
  } catch {
    return false;
  }
};

function open(...args: any[]): Database {
  const [first, options] = openedWith(args), url = first ?? options?.uri;
  const { replicas, staleReads = false, log, uri: _, ...more }: Options = options ?? {};
  const logger = loggerOf(log);
  // A whole number past 2^53 comes as its digits, where mysql2 would round it. A connection keeps 100 statements prepared, where mysql2 keeps 16000, about as many as a server allows all of its clients together.
  const own: PoolOptions = { supportBigNumbers: true, maxPreparedStatements: 100, ...(!evals() && { disableEval: true }), ...more };
  /** What the client has under way: its transactions, streams and reserved connections, which end() waits for. mysql2's own closes their connections under them. */
  const under = new Set<Promise<unknown>>();
  const during = <T>(work: Promise<T>): Promise<T> => {
    const over: Promise<unknown> = work.then(() => {}, () => {}).then(() => under.delete(over));
    under.add(over);
    return work;
  };
  /** Notes a connection that is out, and gives what notes that it is back. */
  const out = (): (() => void) => {
    const { promise, resolve } = Promise.withResolvers<void>();
    void during(promise);
    return resolve;
  };
  const client = (uri: string | undefined) => {
    checkUrl(uri, /^(mysql|mariadb)$/, "reylo/mysql");
    const read = uri === undefined ? undefined : settings(uri), all: PoolOptions = read ? { ...read.own, ...own, ...((own.ssl ?? read.own.ssl) && { ssl: own.ssl ?? read.own.ssl }), uri: read.uri } : own;
    const pool = createPool(all) as unknown as AnyClient;
    // The first that keeps a character of another charset from being read as a quote, and that checks a certificate's name.
    if (!("maxAllowedPacket" in pool["pool"].config.connectionConfig)) throw new TypeError("reylo/mysql runs on mysql2 3.27 or later, and this project gives it an earlier one.");
    const asking = patient(pool);
    if (logger) listenTo(pool, logger);
    letGo(pool, own.idleTimeout ?? IDLE_SECONDS * 1000);
    const connect: Connect = () => createConnection(Object.fromEntries(Object.entries(all).filter(([key]) => !POOL.includes(key)))) as never;
    pool["pool"].on("connection", (core: AnyClient) => reach.set(core, connect));
    const server: Server = {
      several: !!pool["pool"].config.connectionConfig.multipleStatements,
      texts: false,
    };
    const kind = kindOf(server);
    const lent: Lend = async (signal) => {
      const back = out();
      try {
        const on = await lease(pool, signal);
        return { on, give: (done) => (done ? on["release"]() : on["destroy"](), back()) };
      } catch (error) {
        back();
        throw error;
      }
    };
    return {
      client: pool,
      asking,
      server,
      kind,
      async lease() {
        const back = out();
        try {
          const own: AnyClient = await pool["getConnection"](), gone = whenGone(own, back);
          return { client: own, methods: adapt(kind, own), release: (broken?: boolean) => (broken ? drop(own) : own["release"](), gone()) };
        } catch (error) {
          back();
          throw error;
        }
      },
      methods: { ...steady(adapt(kind, pool)), stream: streamMysql(lent, written, server) },
    };
  };
  const { client: pool, asking, server, kind, methods: primary } = client(url);
  const standbys = (replicas ?? []).map((at) => {
    if (!at) throw new TypeError("new Database() was given a replica with no URL. Is its environment variable set?");
    return client(at);
  });
  let ending: Promise<void> | undefined;
  const choosing = new Choosing();
  const open = () => {
    if (ending) throw new Error("Pool is closed.");
  };
  /** Work of the app's own, which is refused once the client is closing, though what it took before may have a while to run. */
  const taken = async <T>(f: () => Promise<T>): Promise<T> => (open(), f());
  // As mysql2's, whose second end() says nothing of how the first went.
  const end = (): Promise<void> =>
    ending?.catch(() => {}) ??
    (ending = held(() => [
      (async () => {
        const busy = () => [...under, ...[...choosing.calls].filter((call) => !call.found).map(({ settled }) => settled), ...asking, ...standbys.flatMap((r) => [...r.asking])];
        for (let all = busy(); all.length; all = busy()) await Promise.all(all);
        await Promise.all([pool["end"](), ...standbys.map((r) => r.client["end"]())]);
      })(),
    ]));
  const reserve = async () => {
    open();
    const over = out();
    let c: AnyClient;
    try {
      c = await pool["getConnection"]();
    } catch (error) {
      over();
      throw error;
    }
    const own = adapt(kind, c), scope = scopeOf(own)!, gone = whenGone(c, over);
    // A transaction left open on it is not the next caller's.
    const back = givingBack(scope, () => void scope.last!((c) => c["query"]("rollback")).then(() => c["release"](), () => c["destroy"]()).then(gone));
    for (const key of Reflect.ownKeys(back)) Object.defineProperty(own, key, { value: back[key], configurable: true });
    return own;
  };
  const root = transactions(standbys.length ? replicated(pool, primary, standbys, progress, staleReads, choosing) : primary, false, OPTIONS, halt, new Scope(false));
  return callable(pool as object, tagOfPool(pool, server, during, taken), {
    ...root,
    transaction: async (...args: any[]) => {
      open();
      const handed = await during<any>(root.transaction(...args));
      // One handed over is out until the app ends it.
      if (!args.some((arg) => typeof arg === "function")) void during(scopeOf(handed)!.over!);
      return handed;
    },
    ...Object.fromEntries((["run", "try"] as const).map((name) => [name, (query: unknown, params?: unknown, options?: RunOptions) => {
      return taken(() => during(root[name](query, params, options)));
    }])),
    stream: (...args: any[]) => {
      open();
      return root.stream(...args);
    },
    reserve,
    end,
    close: end,
    ...(Symbol.asyncDispose && { [Symbol.asyncDispose]: end }),
  }, (key, method) => (TAKES.has(key) ? (...args) => taken(() => method(...args)) : method));
}

type Open = {
  /** Opens a pool of connections to the database `url` names, the first of them when a statement first runs. */
  new (url: string | undefined, options?: Options): Database;
  new (options: Options): Database;
  /** As mysql2's `createPool()` is called. */
  (url: string | undefined, options?: Options): Database;
  (options: Options): Database;
};

/**
 * Reylo's MySQL client, on mysql2:
 *
 * ```ts
 * const sql = new Database(process.env.DATABASE_URL);
 * const user = await sql.run(getUser, { id: 1 });
 * ```
 */
export const Database: Open = function Database(...args: any[]) { return open(...args); } as never;

/** The database `DATABASE_URL` names. */
export const sql: Database = /* @__PURE__ */ lazy(() => open(databaseUrl("reylo/mysql")));
