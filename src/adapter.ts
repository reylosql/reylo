// An adapter: a driver's client wrapped once (`const db = reylo(pool)`), with the methods that
// client can do. Each driver's own is a subpath of the package (src/adapters/), so that a bundle
// holds the one its app imports. A query is data alone (src/statement.ts), so it names no driver.
//
// A transaction is a level of its own over the level it was opened on. One rule keeps the levels
// apart: a level's own work waits for the transaction open under it, since both would run on one
// connection. So two nested transactions started at once take turns, and neither's rollback undoes
// the other's work. A pool runs each statement on whichever connection is free, and has nothing to wait for.
import { checkedOut } from "./cancel.ts";
import type { AbortSignal, AnyClient } from "./definition.ts";
import { MODULE } from "./query-internals.ts";
import { encode, materialize, paramNames, type Batcher, type Bound, type Driver, type Statement } from "./statement.ts";
import { listening, type QueryTrace } from "./trace.ts";

/** A transaction that did not do what its code reads as: one that rolled back where its callback returned, one used after it ended, or a nested one whose savepoint failed. `cause` holds the error behind it. */
export class TransactionError extends Error {
  override readonly name = "TransactionError";
}

type Client = AnyClient;
/** What came of a failed statement: nothing past itself, the end of the level it ran in, or of the whole transaction. */
export type Lost = 0 | 1 | 2;
/** Runs `f` on a connection inside a transaction on `c`: kept where `f` resolves, undone where it rejects. `gone` says the database has undone the whole of it already. */
export type Around = <T>(c: Client, f: (connection: Client) => Promise<T>, gone: () => boolean) => Promise<T>;

/** What a driver's adapter is made of. */
export type Kind = {
  readonly driver: Driver;
  /** The error the database raised, read, or undefined for any other. */
  readonly readError: (error: unknown) => object | undefined;
  /** Whether each statement runs on a connection of its own. */
  readonly pool?: (c: Client) => boolean;
  /** A transaction on `c`, and one inside another on its connection `c`. */
  readonly begin?: Around;
  readonly nest?: Around;
  /** Whether a failed statement ends the level it ran in, as on Postgres. */
  readonly aborts?: true;
  /** What a failed statement on `c` ended, on any other database. */
  readonly lost?: (c: Client, error: any) => Lost | Promise<Lost>;
};

type Level = {
  readonly client: Client;
  readonly parent?: Level | undefined;
  /** The transaction open under this level, until it ends. */
  open?: Promise<void> | undefined;
  /** The level's calls that have not settled. */
  readonly busy: Set<Promise<unknown>>;
  ended?: boolean;
  /** The error a failed statement ended the level with, and whether it ended the whole transaction. */
  dead?: { readonly error: unknown; readonly gone: boolean } | undefined;
};

/** The levels of the connections transactions are opened on, by the connection, so that two adapters over one share it. */
const levels = /* @__PURE__ */ new WeakMap<object, Level>();
const levelOf = (client: Client): Level => {
  let level = levels.get(client);
  if (!level) levels.set(client, (level = { client, busy: new Set() }));
  return level;
};

/** The transaction whose callback is running, where the runtime can say (Node, Bun, and a Worker with nodejs_compat). */
type Storage = { run<T>(level: Level, f: () => T): T; getStore(): Level | undefined };
let storage: Storage | undefined | null = null;
const running = (): Storage | undefined => {
  if (storage === null) {
    try {
      const hooks = (globalThis as any).process?.getBuiltinModule?.("node:async_hooks");
      storage = hooks && (new hooks.AsyncLocalStorage() as Storage);
    } catch {
      storage = undefined;
    }
  }
  return storage!;
};

/** Refuses a call on a level that has ended, or that a failed statement ended. */
export function alive(level: Pick<Level, "ended" | "dead">): void {
  if (level.ended) throw new TransactionError("This transaction has ended: await each call on it inside its callback.");
  if (level.dead) throw new TransactionError("A statement failed in this transaction, which ended it. Run a statement that may fail with tx.try().", { cause: level.dead.error });
}

/** `run` once the transaction open under `level` has ended, waited for no longer than `signal` lasts; at once where there is none. */
async function inTurn<T>(level: Level, run: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  if (level.open) for (let own = storage?.getStore(); own; own = own.parent) if (own.parent === level && !own.ended) throw new TransactionError("This call would wait for the transaction it is made in. Call it on the tx the callback is given.");
  while (level.open) await checkedOut(level.open, signal, () => {});
  alive(level);
  return run();
}

/** The statement of a query, for the database `d`'s client runs. */
export function statementOf(query: unknown, d: Driver): Statement {
  const q = (query as { [MODULE]?: Statement } | null | undefined)?.[MODULE];
  if (!q) throw new TypeError("This takes a query, imported from its .sql file.");
  if (q.dialect !== d.dialect) throw new TypeError(`${q.source ?? "This query"} is written for ${q.dialect}, and this is ${d.label}.`);
  return q;
}

/** Puts the query's file before the message of an error of Reylo's own. */
export function named(q: Statement, error: unknown): unknown {
  if (q.source && error instanceof Error && "~reylo" in error && !error.message.startsWith(q.source)) {
    const { message, stack } = error;
    error.message = `${q.source}: ${message}`;
    // V8 writes the stack when it is first read, with the message as it is then; one written earlier still has the old message in its first line.
    if (typeof stack === "string") error.stack = stack.replace(message, () => error.message);
  }
  return error;
}

/** `run`, published on the tracing channel where anything listens (src/trace.ts). */
export function traced<T>(query: unknown, client: unknown, params: unknown, sync: boolean, run: (context?: QueryTrace) => T): T {
  const tracing = listening();
  if (!tracing) return run();
  const context: QueryTrace = { query: query as QueryTrace["query"], client, params: (params ?? {}) as QueryTrace["params"], sync };
  return sync ? tracing.traceSync(() => run(context), context) : (tracing.tracePromise(() => run(context) as Promise<unknown>, context) as T);
}

export type Options = { readonly signal?: AbortSignal | undefined };

/** Refuses an option passed where the call would not see it, which the types let through for a statement that takes no parameters: a signal, and what a method takes beside it (`also`, stream()'s pageSize). */
export function placed(q: Statement, params: any, options: any, also?: string): void {
  const signal = (v: any) => typeof v?.aborted === "boolean";
  const option = signal(options) || signal(params?.signal) ? "signal" : also && params?.[also] !== undefined ? also : undefined;
  if (option && (signal(options) || !paramNames(q).includes(option))) throw new TypeError(`A ${option} goes in the options, after the parameters: db.${option === "signal" ? "run" : "stream"}(query, {}, { ${option} }).`);
}

/** The refusal of a client that is not the adapter's. */
export function check(d: Driver, client: any): void {
  if (client && d.is(client)) return;
  const took = client?.constructor?.name;
  throw new TypeError(`This reylo() takes ${d.label}, and was given ${took ? `a ${took}` : String(client)}. Import the reylo() of its driver, such as reylo/pg, and pass the driver's own client.`);
}

/** A statement's rows on `client`. `sent` is called once it may have reached the database. */
async function send(d: Driver, client: Client, q: Statement, bound: Bound, sent: () => void): Promise<unknown[]> {
  const { signal } = bound;
  if (signal?.aborted) throw signal.reason;
  if (q.before) await q.before((text) => d.run!(client, { dialect: q.dialect, sql: text, bare: 1, params: [], row: (v) => v[0] }, { text, values: [], marks: undefined }).then((rows) => rows[0]), client);
  if (signal?.aborted) throw signal.reason;
  sent();
  try {
    return await d.run!(client, q, bound);
  } catch (error) {
    // A statement its driver cancelled fails with the signal's reason; any other error is its own.
    throw bound.taken && signal!.aborted && cancelled(error, signal!) ? signal!.reason : error;
  }
}

/** Whether `error` is the cancellation's own: the signal's reason, an AbortError, or Postgres's query_canceled, itself or as what a driver's error wraps. */
function cancelled(error: any, signal: AbortSignal): boolean {
  for (let depth = 0; error && depth < 4; depth++, error = error.cause ?? error.sourceError) if (error === signal.reason || error.name === "AbortError" || error.code === "57014") return true;
  return false;
}

/** The driver's client under a Drizzle database or transaction, which its session keeps (on `tx` inside a libSQL transaction), or `client` itself. */
export function under(client: any): Client {
  const session = typeof client?.select === "function" ? client.session : undefined;
  return session?.tx ?? session?.client ?? client;
}

/** The methods of every adapter whose client answers through a promise. `batch` runs bound queries as one batch of the driver's own, which waits for a transaction open on the connection as any call does. */
export function adapt(kind: Kind, client: Client, batch?: (queries: any) => Promise<unknown[]>): any {
  check(kind.driver, client);
  const level = kind.pool?.(client) || !kind.begin ? { client, busy: new Set<never>() } : levelOf(client);
  return { ...methods(kind, level), ...(batch && { batch: (queries: unknown) => inTurn(level, () => batch(queries)) }) };
}

function methods(kind: Kind, level: Level): any {
  const { driver } = kind;
  const kept = <T>(call: Promise<T>): Promise<T> => {
    // A transaction ends once its calls have, so that none is left running past its commit.
    if (level.parent) {
      level.busy.add(call);
      const done = () => void level.busy.delete(call);
      call.then(done, done);
    }
    return call;
  };
  const run = (query: unknown, params?: unknown, options: Options = {}): Promise<any> =>
    kept(
      traced(query, level.client, params, false, async (trace) => {
        const q = statementOf(query, driver);
        const { signal } = options;
        try {
          placed(q, params, options);
          const bound = encode(q, params);
          Object.assign(bound, { signal, trace });
          return materialize(q, await inTurn(level, async () => {
            let sent = false;
            try {
              return await send(driver, level.client, q, bound, () => (sent = true));
            } catch (error) {
              // Reylo's own refusals are TypeErrors, of a value before it is sent or of a row the statement has returned.
              if (level.parent && sent && (!(error instanceof TypeError) || error === signal?.reason)) await fail(kind, level, error);
              throw error;
            }
          }, signal));
        } catch (error) {
          throw named(q, error);
        }
      }),
    );
  const transaction = <T>(f: (tx: any) => Promise<T>, signal?: AbortSignal): Promise<T> => kept(inTurn(level, () => open(kind, level, f), signal));
  return {
    run,
    async try(query: unknown, params?: unknown, options?: Options) {
      try {
        // Where a failed statement ends its transaction, one whose error is handed back runs in a transaction of its own inside it, so that its caller can go on.
        return { value: await (level.parent && kind.aborts ? transaction((tx) => tx.run(query, params, options), options?.signal) : run(query, params, options)) };
      } catch (error) {
        const read = options?.signal?.aborted && error === options.signal.reason ? undefined : kind.readError(error);
        if (!read) throw error;
        return { error: read };
      }
    },
    ...(kind.begin && { transaction: (f: (tx: any) => Promise<unknown>) => transaction(f) }),
  };
}

/** Marks what a failed statement ended, so that nothing runs outside the transaction it was meant for: a MySQL deadlock undoes it whole, and what follows would commit by itself. */
async function fail(kind: Kind, level: Level, error: unknown): Promise<void> {
  const lost = kind.aborts ? 1 : ((await kind.lost?.(level.client, error)) ?? 0);
  for (let at: Level | undefined = level; at?.parent && lost; at = lost === 2 ? at.parent : undefined) at.dead ??= { error, gone: lost === 2 };
}

function open<T>(kind: Kind, level: Level, f: (tx: any) => Promise<T>): Promise<T> {
  let tx: Level | undefined;
  const work = (level.parent ? kind.nest! : kind.begin!)(
    level.client,
    async (client) => {
      const own = (tx = { client, parent: level, busy: new Set() } as Level);
      const body = async () => await f(methods(kind, own));
      try {
        const result = await (running()?.run(own, body) ?? body());
        // A call the callback did not await is part of the transaction, and so is its failure.
        while (own.busy.size) for (const call of await Promise.allSettled(own.busy)) if (call.status === "rejected") throw call.reason;
        if (own.dead) throw new TransactionError("This transaction was rolled back: a statement in it failed, and its callback still returned. Run a statement that may fail with tx.try().", { cause: own.dead.error });
        return result;
      } finally {
        own.ended = true;
        await Promise.allSettled(own.busy);
      }
    },
    () => tx?.dead?.gone === true,
  );
  if (level.parent || !kind.pool?.(level.client)) level.open = work.then(() => {}, () => {}).then(() => void (level.open = undefined));
  return work;
}

let savepoints = 0;
/** A connection's transaction in SQL: what opens it, what keeps it, and what undoes it. */
export const TRANSACTION = ["begin", "commit", "rollback"] as const;
/** The same for one inside another. */
export const savepoint = (): readonly string[] => {
  const name = `reylo_${++savepoints}`;
  return [`savepoint ${name}`, `release savepoint ${name}`, `rollback to savepoint ${name}`, `release savepoint ${name}`];
};

/** `f` between the statements that open a transaction, unless one is open, and keep or undo it. `broken` is told where undoing it failed, as on a lost connection; without it, that is the call's error, since the level around would carry on. */
export async function between<T>(say: (sql: string) => Promise<unknown>, [start, keep, ...undo]: readonly (string | undefined)[], f: () => Promise<T>, gone: () => boolean, broken?: () => void): Promise<T> {
  if (start) await say(start);
  try {
    const result = await f();
    if (keep) await say(keep);
    return result;
  } catch (error) {
    if (!gone()) {
      try {
        for (const sql of undo) await say(sql!);
      } catch (failed) {
        if (!broken) throw new TransactionError(`This nested transaction failed, and undoing it failed too: ${(failed as Error)?.message}`, { cause: error });
        broken();
      }
    }
    throw error;
  }
}

const COMMITTED = "The batch committed, and a result could not be read: ";

/** Runs bound queries as one batch of the driver's own, each result traced and read as its own run's. */
export async function batched(d: Driver, client: Client, { statement, run, rows }: Batcher, bound: readonly { readonly query: unknown; readonly params: unknown }[]): Promise<unknown[]> {
  const items = bound.map((item) => {
    if (!item?.query) throw new TypeError("batch() takes queries with their parameters bound, as query.bindParams(params) returns them.");
    const q = statementOf(item.query, d);
    try {
      const values = encode(q, item.params);
      return { ...item, q, values, statement: statement(q, values) };
    } catch (error) {
      throw named(q, error);
    }
  });
  if (!items.length) return [];
  // Sent when the first query's result is read, inside its trace. An error before the commit fails the batch, so each query's trace reports it.
  let all: Promise<readonly unknown[]> | undefined;
  return Promise.all(
    items.map(({ query, params, q, values }, i) =>
      traced(query, client, params, false, async (trace) => {
        const results = await (all ??= run(items.map((item) => item.statement)));
        try {
          values.trace = trace;
          return materialize(q, await rows(q, results[i], values));
        } catch (error) {
          const own = named(q, error);
          // The database has committed every statement by now, and the message says so.
          if (own instanceof Error) own.message = COMMITTED + own.message;
          throw own;
        }
      }),
    ),
  );
}

/** What an adapter whose client answers at once is made of. */
export type SyncKind = {
  readonly driver: Driver;
  readonly readError: (error: unknown) => object | undefined;
  /** A statement of Reylo's own, for a transaction's savepoints. */
  readonly say?: (c: Client, sql: string) => unknown;
  /** The driver's own transaction, for a client that takes none in SQL (a Durable Object's storage). */
  readonly around?: <T>(c: Client, f: () => T) => T;
};

type SyncLevel = { ended?: boolean; dead?: Level["dead"]; readonly parent?: SyncLevel | undefined };

/** The methods of an adapter whose client answers at once, none of them a promise. */
export function adaptSync(kind: SyncKind, client: Client, level: SyncLevel = {}): any {
  const { driver, say, around } = kind;
  if (!level.parent) check(driver, client);
  const run = (query: unknown, params?: unknown): unknown =>
    traced(query, client, params, true, (trace) => {
      const q = statementOf(query, driver);
      try {
        alive(level);
        const bound = encode(q, params);
        bound.trace = trace;
        return materialize(q, driver.sync!(client, q, bound));
      } catch (error) {
        if (level.parent && !(error instanceof TypeError || error instanceof TransactionError) && say && ended((sql) => say(client, sql))) for (let at: SyncLevel | undefined = level; at?.parent; at = at.parent) at.dead ??= { error, gone: true };
        throw named(q, error);
      }
    });
  return {
    run,
    try(query: unknown, params?: unknown) {
      try {
        return { value: run(query, params) };
      } catch (error) {
        const read = kind.readError(error);
        if (!read) throw error;
        return { error: read };
      }
    },
    transaction(f: (tx: any) => unknown): unknown {
      alive(level);
      const tx: SyncLevel = { parent: level };
      const body = () => {
        try {
          const result = f(adaptSync(kind, client, tx)) as { then?: unknown };
          if (typeof result?.then === "function") {
            (result as Promise<unknown>).then(() => {}, () => {});
            throw new TransactionError("This driver answers at once, and so does its transaction: its callback returned a promise, so it was rolled back. Pass a function that is not async, and await nothing in it.");
          }
          if (tx.dead) alive(tx);
          return result;
        } finally {
          tx.ended = true;
        }
      };
      if (around) return around(client, body);
      const [start, keep, ...undo] = savepoint();
      say!(client, start!);
      try {
        const result = body();
        say!(client, keep!);
        return result;
      } catch (error) {
        if (!tx.dead?.gone) for (const sql of undo) say!(client, sql);
        throw error;
      }
    },
  };
}

/** Whether SQLite has undone the open transaction whole, as it does on a full disk or a trigger's `raise(rollback)`: it takes a `begin` only where none is open. */
export function ended(say: (sql: string) => unknown): boolean {
  try {
    say("begin");
  } catch {
    return false;
  }
  say("rollback");
  return true;
}
