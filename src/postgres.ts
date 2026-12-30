// reylo/postgres: Reylo's own Postgres driver, which is postgres.js with Reylo's methods on its
// client. Everything postgres.js's client does, it does unchanged: `import postgres from "postgres"`
// may become `import { Database as postgres } from "reylo/postgres"`.
import postgres from "postgres";
import { adapt, type Around, type Kind, type Start } from "./adapter.ts";
import type { Runner } from "./adapter-types.ts";
import type { AnyClient } from "./definition.ts";
import { setNatives } from "./drivers-postgres.ts";
import { checkUrl, databaseUrl, held, openedWith, unreadable, IDLE_SECONDS, lazy } from "./lazy.ts";
import { jsTexts } from "./drivers-postgres.ts";
import { loggerOf, type Log } from "./log.ts";
import { logQueries } from "./log-postgres.ts";
import { steady } from "./lost.ts";
import { ownMethods } from "./own-methods.ts";
import { postgresJsKind } from "./postgres-js-kind.ts";
import { Choosing, replicated, WAIT_MS, type Lease, type Progress, type Standby } from "./replicas.ts";
import type { RunsStandard } from "./standard-query.ts";
import type { StreamOptions, Streams } from "./stream.ts";
import { givingBack, Scope, scopeOf, type Call } from "./scope.ts";
import { callable, isTemplate } from "./tag.ts";
import { rows, streamWithin } from "./stream-held-postgres.ts";
import { streamPostgresJs } from "./stream-postgres.ts";
import { inTurn, isQuery, noteSignals, toldToRun } from "./turn-postgres.ts";
import { given, transactions, Watch, whole, WRITES, type EndsAsync, type Given, type Halt, type Held, type Retries, type TransactionOptions as Common } from "./transactions.ts";

/** postgres.js's options, under its own names, and Reylo's. */
export type Options<Types extends Record<string, postgres.PostgresType> = {}> = postgres.Options<Types> & {
  /** The URLs of read replicas: a query Reylo knows only reads runs on one of them, in turn, unless it is in a transaction. */
  readonly replicas?: readonly (string | undefined)[] | undefined;
  /** `true` to read a replica without asking whether it holds every write that has committed. */
  readonly staleReads?: boolean | undefined;
  /** `true` to print each statement with its values and how long it took, or a function to be given them. */
  readonly log?: Log | undefined;
};

/** What a transaction takes. */
export type TransactionOptions = Common & {
  /** `true` for a serializable transaction that only reads to wait, before it starts, until it can fail for no other one's sake. */
  readonly deferrable?: boolean | undefined;
};

interface Tag {
  /** A statement written in place, each value bound as a parameter. It runs when it is awaited, and inside another one it is a piece of it. */
  <T extends readonly (object | undefined)[] = postgres.Row[]>(strings: TemplateStringsArray, ...values: readonly any[]): postgres.PendingQuery<T>;
  /** A name to write quoted, or rows and lists to write where the words before them say. */
  (value: string | object, ...columns: any[]): any;
}

/** What runs statements and queries: a transaction, and the client itself too, so that a function which takes one takes either. */
export interface Transaction extends Tag, Runner<"postgres">, RunsStandard<"postgres">, Streams {
  run: RunsStandard<"postgres">["run"] & Runner<"postgres">["run"];
  /** The rows of a query that only reads, or of a statement written in place, a page at a time. The connection goes back after the last row, a `break` or an error. */
  stream: Streams["stream"] & (<T extends readonly any[]>(statement: postgres.PendingQuery<T>, options?: StreamOptions) => AsyncIterable<T[number]>);
  /** Runs `f` in a transaction: it commits when `f` returns, and rolls back when it throws. Inside a transaction it opens one within it, on a savepoint. */
  transaction<const T>(f: (tx: Tx) => Promise<T>): Promise<Given<T>>;
  transaction<const T>(options: TransactionOptions & Retries, f: (tx: Tx) => Promise<T>): Promise<Given<T>>;
  /** Opens a transaction to end by hand: `await using tx = await sql.transaction()` rolls it back where its scope is left without `tx.commit()`. */
  transaction(options?: TransactionOptions): Promise<Tx & Held>;
}
/** A transaction as it is handed out: postgres.js's own, with Reylo's methods. */
type Tx<Types extends Record<string, unknown> = {}> = Transaction & {
  savepoint<T>(f: (tx: Tx<Types>) => T | Promise<T>): Promise<Awaited<T>>;
  savepoint<T>(name: string, f: (tx: Tx<Types>) => T | Promise<T>): Promise<Awaited<T>>;
} & postgres.TransactionSql<Types>;

/** Reylo's Postgres client: postgres.js's `sql`, with `run`, `try`, `transaction` and `stream`. */
export type Database<Types extends Record<string, unknown> = {}> = Transaction & {
  begin<T>(f: (tx: Tx<Types>) => T | Promise<T>): Promise<T extends readonly unknown[] ? { -readonly [K in keyof T]: Awaited<T[K]> } : Awaited<T>>;
  begin<T>(options: string, f: (tx: Tx<Types>) => T | Promise<T>): Promise<T extends readonly unknown[] ? { -readonly [K in keyof T]: Awaited<T[K]> } : Awaited<T>>;
  /** Takes a connection out of the pool, for what one keeps between statements. `using` gives it back. */
  reserve(): Promise<Transaction & postgres.ReservedSql<Types>>;
  /** Hears a channel's notifications until `unlisten()`, or until the scope of an `await using` is left. */
  listen(...args: Parameters<postgres.Sql["listen"]>): Promise<Awaited<ReturnType<postgres.Sql["listen"]>> & EndsAsync>;
} & postgres.Sql<Types>;

/** postgres.js's own begin() or savepoint() of a client dressed here, which adds Reylo's methods to what it hands its callback. */
const BEGIN = "~begin";
const around: Around = (c, f, _gone, _trying, start) => c[BEGIN](f, mode(start));
/** A transaction's options as `begin` takes them. */
const mode = ({ isolationLevel, readOnly, deferrable }: Start = {}): string => [isolationLevel && `isolation level ${isolationLevel}`, readOnly && "read only", deferrable && "deferrable"].filter(Boolean).join(" ");
/** Stops what a transaction is running. postgres.js before 4.4 has no cancel() here, so what is running ends first. */
const halt: Halt = { stop: async (tx) => tx["cancel"]?.() };
const OPTIONS = ["isolationLevel", "readOnly", "deferrable", "retries", "signal"];
const base = /* @__PURE__ */ postgresJsKind();
const kind: Kind = /* @__PURE__ */ (() => ({
  ...base,
  begin: around,
  nest: around,
  own: ownMethods({
    // A client of its own over the connection's: postgres.js hands a reserved connection out once, and each transaction on it has methods of its own.
    dress(c, methods, call, scope, nested) {
      const watch = nested ? (scope.watch = new Watch(toldToRun)) : undefined;
      const tag = (...args: any[]) => {
        const made = (c as any)(...args);
        if (!isTemplate(args[0])) return made;
        watch?.add(made, args[0], args.slice(1));
        return inTurn(made, call);
      };
      beginning(c);
      const own = transactions({ ...methods, stream: streamWithin(c, call, scope, nested) }, typeof c["savepoint"] === "function" || nested, OPTIONS, halt, scope);
      /** postgres.js's own savepoint, whose statements others may run among, as in postgres.js. A transaction of Reylo's would wait for its end. */
      const savepoint = (name: "savepoint" | "begin") => async (...args: any[]) => {
        scope.free();
        const f = args.at(-1);
        if (typeof f !== "function") return c[name](...args);
        const { promise: gone, reject } = Promise.withResolvers<never>(), free = scope.take({ itself: true, end: reject });
        gone.catch(() => {});
        scope.savepoints++;
        try {
          // Its failure is its own: what it undid is all that is lost.
          const [done, result] = await call(async () => c[name](...args.slice(0, -1), enclosed(f, gone)).then((result: unknown) => [true, result], (error: unknown) => [false, error]), false);
          if (!done) throw result;
          return result;
        } finally {
          scope.savepoints--;
          free();
        }
      };
      const nesting = (...args: any[]) => {
        if (typeof args[0] === "string" && nested) throw new TypeError("A transaction inside another runs on a savepoint, which takes no mode of its own.");
        return own.transaction(args.find((arg) => typeof arg === "function"));
      };
      return callable(
        c,
        tag,
        {
          ...own,
          ...(typeof c["savepoint"] === "function" ? { savepoint: savepoint("savepoint"), begin: savepoint("begin") } : nested && { savepoint: nesting, begin: nesting }),
          ...(!nested && typeof c["release"] === "function" && givingBack(scope, () => c["release"]())),
        },
        // Whatever makes a query, batch() too. notify() makes and sends one itself.
        (key, method) => (...args) => {
          if (key === "notify") return call(() => method(...args));
          const made = method(...args);
          if (!isQuery(made)) return made;
          // Its queries run with it.
          if (key === "batch") watch?.add(made, args[0].find((one: AnyClient) => WRITES.test(one["strings"][0]))?.strings ?? [""], args[0]);
          return inTurn(made, call);
        },
      );
    },
    // Each value goes as text of no declared type, which the server reads as its parameter's.
    standard: async (c, query, input) => query.decode(await jsTexts(c["unsafe"](query.text, query.encode(input).map((v) => c["typed"](v, 705)), { prepare: true })) as never),
  }),
}))();

/** Gives a client of postgres.js's what opens a transaction of Reylo's on it, which hands over postgres.js's own client of that transaction. */
function beginning(c: AnyClient): void {
  const own = c["savepoint"] ?? c["begin"];
  // A reserved connection has neither: its transaction is Reylo's own, in SQL.
  c[BEGIN] ??= own
    ? (f: (tx: AnyClient) => unknown, how: string) => own.call(c, ...(how ? [how] : []), f)
    : (f: (c: AnyClient) => Promise<unknown>, how: string) => base.nest!(c, async (c) => (how && (await c["unsafe"](`set transaction ${how}`)), f(c)), () => false);
}

/** What postgres.js's own begin() or savepoint() is given: the app's function, on a client with Reylo's methods, with what it leaves open ended before the transaction is. */
const enclosed = (f: (tx: any) => unknown, gone?: Promise<never>) => async (c: AnyClient) => {
  const tx = adapt(kind, c), scope = scopeOf(tx)!;
  try {
    const result = await (gone ? Promise.race([given(f(tx)), gone]) : given(f(tx)));
    whole(tx);
    await scope.finish();
    return result;
  } catch (error) {
    await scope.finish(error);
    throw error;
  }
};

/** postgres.js's client itself, with Reylo's methods, on it and on every connection it hands out. */
function dress(c: AnyClient, methods: any): any {
  beginning(c);
  const { begin, reserve, listen } = c;
  c.begin = (...args: any[]) => {
    const f = args.pop();
    return begin.call(c, ...args, typeof f === "function" ? enclosed(f) : f);
  };
  c.listen = async (...args: any[]) => {
    const heard = await listen.apply(c, args);
    return Object.assign(heard, { [Symbol.asyncDispose]: () => heard.unlisten() });
  };
  c.reserve = (...args: any[]) => {
    const pending = reserve.apply(c, args);
    const dressed = pending.then((reserved: AnyClient) => adapt(kind, reserved));
    return Object.assign(dressed, { cancel: pending.cancel, signal: (signal: unknown) => (pending.signal(signal), dressed) });
  };
  return Object.assign(c, transactions(methods, false, OPTIONS, halt, new Scope(false)));
}

/**
 * Where the servers stand in the primary's write-ahead log, which Postgres lets any role ask. A commit
 * shows once the log is flushed past it, so that is how far a replica must be. What is written after
 * it holds no commit anyone has seen, and a replica gets it only once it is flushed. A commit made
 * under `synchronous_commit = off` shows before it is flushed: where that is the server's setting,
 * the end of what is written is asked for. One made so in a session of its own can be missed until it
 * is flushed, a moment later: the server names no commit that has yet to be.
 */
const progress: Progress = {
  // Sent at once, so that it runs before what is asked of the primary after it.
  position: async (primary) => (await primary.unsafe("select (case current_setting('synchronous_commit') when 'off' then pg_current_wal_insert_lsn() else pg_current_wal_flush_lsn() end)::text as at", [], { prepare: true }).execute())[0]?.at,
  async reached(c, position) {
    // Sent together, in one round trip. Each is told to start, since a query of postgres.js's waits to be awaited, and what follows would go first.
    const wait = c["unsafe"](`do $$ declare until timestamptz := clock_timestamp() + interval '${WAIT_MS} milliseconds'; begin while pg_last_wal_replay_lsn() < '${position}'::pg_lsn and clock_timestamp() < until loop perform pg_sleep(0.001); end loop; end $$`).execute();
    const there = c["unsafe"]("select coalesce(pg_is_in_recovery() and pg_last_wal_replay_lsn() >= $1::pg_lsn, false) as ok", [position], { prepare: true }).execute();
    return !!(await Promise.all([wait, there]))[1][0]?.ok;
  },
};

/** stream() of a query, and of a statement written in place, through postgres.js's own cursor. */
const streamed = (c: AnyClient) => {
  const stream = streamPostgresJs(c as never);
  return (query: any, ...rest: any[]) => (typeof query?.cursor === "function" ? rows(query, rest[0]) : stream(query, ...rest));
};
/** postgres.js's own readers, from a client nobody set any on. It opens no connection. */
let asked = false;
function natives(): void {
  if (asked) return;
  const c = postgres({ no_subscribe: true } as object), { parsers } = c.options as { parsers: Record<number, unknown> };
  const query = c`select 1` as unknown as AnyClient;
  if (typeof query["parsers"] !== "function") throw new TypeError("reylo/postgres runs on postgres.js 4.2 or later, and this project gives it an earlier one.");
  setNatives({ number: parsers[23], bool: parsers[16] });
  noteSignals(query);
  asked = true;
}

/** Takes a connection of a client's own for as long as what runs on it does. */
const leasing = (client: AnyClient): (() => Promise<Lease>) => {
  const reserve = client["reserve"].bind(client);
  return async () => {
    const own = await reserve();
    return { client: own, methods: adapt(kind, own), release(broken) {
      // One that says nothing is closed once it leaves a cancel unanswered too.
      if (broken) Promise.resolve(own.cancel?.()).catch(() => {});
      own.release();
    } };
  };
};

/** Settles with `work`, or once `seconds` have passed. */
const within = (work: Promise<unknown>, seconds?: number | null): Promise<unknown> => {
  if (seconds == null) return work;
  const { promise, resolve } = Promise.withResolvers<unknown>(), timer = setTimeout(resolve, seconds * 1000);
  return Promise.race([work, promise]).finally(() => clearTimeout(timer));
};

function open(...args: any[]): Database {
  natives();
  const [url, options] = openedWith(args);
  const { replicas, staleReads = false, log, ...own }: Options = options ?? {};
  const logger = loggerOf(log), quiet: (() => void)[] = [];
  // A script ends when its work does, and a pool nobody uses any more, or closes, lets its connections go.
  const connect = (at: string | undefined) => {
    checkUrl(at, /^postgres(ql)?$/, "reylo/postgres");
    // A password with a / or a ? in it, which postgres.js would look up as the host. URL refuses some it reads, with a socket or several hosts.
    if (at && /^\w+:\/\/(?![^/?]*@)(?:[^/?]*\/[^?]*@|[^/?[]*:[^\d,/?])/.test(at)) throw unreadable();
    const all: postgres.Options<any> = { unref_sockets: true, idle_timeout: IDLE_SECONDS, ...own };
    const c = at === undefined ? postgres(all) : postgres(at, all);
    if (logger) quiet.push(logQueries(c as unknown as AnyClient, logger));
    return c;
  };
  const c = connect(url) as AnyClient;
  const primary = { ...steady(adapt(kind, c)), stream: streamed(c) };
  const standbys = (replicas ?? []).map((at): Standby => {
    if (!at) throw new TypeError("new Database() was given a replica with no URL. Is its environment variable set?");
    const client = connect(at) as AnyClient;
    return { client, lease: leasing(client), methods: { ...steady(adapt(kind, client)), stream: streamed(client) } };
  });
  const { end, close } = c, choosing = new Choosing(), last = leasing(c), others = standbys.map(({ client }) => ({ end: client["end"].bind(client), close: client["close"].bind(client) }));
  c.end = (o?: { timeout?: number | null }) => {
    choosing.ended = true;
    // postgres.js takes nothing new from here on, but for what a connection it has already lent runs.
    for (const call of choosing.calls) {
      if (call.found || call.last) continue;
      const own = (call.last = last());
      // Past its deadline, an end leaves it none.
      own.then((own) => call.settled.then(() => own.release())).catch(() => {});
    }
    // A replica is left once nothing is open on it, or once these are over: what it still holds then is what it never answered.
    const left = (close: () => Promise<unknown>) => within(Promise.race([choosing.all("over"), choosing.all("settled").then(close)]), o?.timeout);
    return held(() => [end.call(c, o), ...others.map(({ end, close }) => left(close).then(() => end({ timeout: 0 })))]).finally(() => quiet.forEach((stop) => stop()));
  };
  // It ends no pool: a connection opened after it stays open.
  c.close = () => held(() => [choosing.all("settled").then(() => Promise.all([close.call(c), ...others.map(({ close }) => close())]))]);
  if (Symbol.asyncDispose) Reflect.set(c, Symbol.asyncDispose, () => c.end());
  for (const { client } of standbys) beginning(client);
  return dress(c, standbys.length ? replicated(c, primary, standbys, progress, staleReads, choosing) : primary);
}

type Custom = Record<string, postgres.PostgresType>;
/** The JavaScript type of each custom type, as postgres.js reads them. */
type Read<Types extends Custom> = { [K in keyof Types]: Types[K] extends { serialize: (value: infer R) => any; parse: (raw: any) => infer R } ? R : never };
type Open = {
  /** Opens a pool of connections to the database `url` names, the first of them when a statement first runs. */
  new <Types extends Custom = {}>(url: string | undefined, options?: Options<Types>): Database<Read<Types>>;
  new <Types extends Custom = {}>(options?: Options<Types>): Database<Read<Types>>;
  /** As postgres.js's `postgres()` is called. */
  <Types extends Custom = {}>(url: string | undefined, options?: Options<Types>): Database<Read<Types>>;
  <Types extends Custom = {}>(options?: Options<Types>): Database<Read<Types>>;
} & { [K in keyof typeof postgres]: (typeof postgres)[K] };

/**
 * Reylo's Postgres client, on postgres.js:
 *
 * ```ts
 * const sql = new Database(process.env.DATABASE_URL);
 * const user = await sql.run(getUser, { id: 1 });
 * ```
 */
export const Database: Open = /* @__PURE__ */ Object.assign(function Database(...args: any[]) { return open(...args); }, postgres) as never;

/**
 * What `DATABASE_URL` leaves out, as the type check has it (engine/native/src/postgres.rs), so that
 * the app reaches the server its queries were typed on: postgres.js takes each from PGHOST, PGPORT
 * and the rest where they are set.
 */
function unnamed(url: string): postgres.Options<any> {
  const [, login = "", hosts = "", database, query] = /^\w+:\/\/(?:([^/?]*)@)?([^/?]*)(?:\/([^?]*))?(?:\?(.*))?$/.exec(url) ?? [], asked = new URLSearchParams(query);
  const { env } = process, given = decodeURIComponent(login.split(":", 1)[0]!), user = given || asked.getAll("user").at(-1) || env["USER"] || env["USERNAME"];
  return {
    ...(!hosts && !asked.get("host") && { host: "localhost" }),
    ...(!/:\d+(?:,|$)/.test(hosts) && !asked.get("port") && { port: 5432 }),
    ...(!given && user && { user }),
    ...(!database && !asked.get("dbname") && user && env["PGDATABASE"] && { database: user }),
  };
}

/** The database `DATABASE_URL` names. */
export const sql: Database = /* @__PURE__ */ lazy(() => {
  const url = databaseUrl("reylo/postgres");
  return open(url, unnamed(url));
});
