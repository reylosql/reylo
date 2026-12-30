// An adapter: a driver's client wrapped once (`const db = reylo(pool)`), with the methods that
// client can do. Each driver's own is a subpath of the package (src/adapters/), so that a bundle
// holds the one its app imports. A query is data alone (src/statement.ts), so it names no driver.
//
// A transaction is a level of its own over the level it was opened on, and one queue for each
// connection keeps the levels apart: a transaction waits for every call made before it on its
// connection, and every call made after it waits for its end. So neither of two nested transactions
// started at once undoes the other's work, nor that of a statement started beside them. On a
// connection the app holds, a statement goes to the driver the moment it is called, unless it waits
// for a transaction of Reylo's: held back any longer, it could follow a rollback of the app's own,
// and commit by itself. The app's release() of a connection waits for every call made before it. A
// pool runs each statement on whichever connection is free, and has no order to keep.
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
/** Runs `f` on a connection inside a transaction on `c`: kept where `f` resolves, undone where it rejects. `gone` says the database has undone the whole of it already, so undoing it may fail. Where `trying`, `f` sends one statement, which needs no transaction on a connection the app holds in none. */
export type Around = <T>(c: Client, f: (connection: Client) => Promise<T>, gone: () => boolean, trying?: boolean, start?: Start) => Promise<T>;
/** How a transaction of Reylo's own drivers opens (src/transactions.ts). */
export type Start = { readonly isolationLevel?: string | undefined; readonly readOnly?: boolean | undefined; readonly deferrable?: boolean | undefined; /** Ends its wait for the connection. */ readonly signal?: AbortSignal | undefined };

/** What a driver's adapter is made of. */
export type Kind = {
  readonly driver: Driver;
  /** The error the database raised, read, or undefined for any other. */
  readonly readError: (error: unknown) => object | undefined;
  /** Whether each statement runs on a connection of its own. */
  readonly pool?: (c: Client) => boolean;
  /** What stands for the connection of `c`, where the app may hold more than one object for it. */
  readonly connection?: (c: Client) => Client;
  /** Has the app's release() of a connection wait for the calls on it, where a pool lends it on (`holding`). */
  readonly lent?: (connection: Client, queue: Queue) => void;
  /** A transaction on `c`, and one inside another on its connection `c`. */
  readonly begin?: Around;
  readonly nest?: Around;
  /** Whether a failed statement ends the level it ran in, as on Postgres. */
  readonly aborts?: true;
  /** Whether the statements of a transaction of Reylo's go to the driver without waiting for one another, on Postgres alone: there the statements after a failed one fail too, where another database may have left the transaction by then, and would commit them. pg 9 refuses two at once. */
  readonly pipelines?: true;
  /** Whether the statement runs alone on the app's own connection too: the driver takes none while another runs, or could send this one after a later one. */
  readonly serial?: (c: Client, q: Statement, bound: Bound) => boolean;
  /** Whether the client says it is in a transaction, one the app or its driver opened. */
  readonly within?: (c: Client) => boolean;
  /** Remembers the transaction before a statement's own checks. While the client has yet to answer something it was sent, the app's rollback maybe, wait and check again. */
  readonly guard?: (waiting: boolean) => () => Promise<void> | undefined;
  /** What a failed statement on `c` ended, on any other database. */
  readonly lost?: (c: Client, error: any) => Lost | Promise<Lost>;
  /** Where the error alone says that it undid the whole of any transaction its statement was in, as a deadlock's does, the refusal of the statements that were waiting behind it. */
  readonly undone?: (error: unknown) => TransactionError | undefined;
  /** What Reylo's own drivers make of the methods (src/own-methods.ts). */
  readonly own?: (tools: Tools) => any;
};
/** A level's methods, and what they are made with. */
export type Tools = { readonly kind: Kind; readonly level: Level; readonly methods: any; /** Holds a transaction open until a call of its own has ended. */ readonly kept: <T>(call: Promise<T>) => Promise<T> };

type Queue = {
  /** The calls on one connection that have not ended. */
  readonly calls: Set<Promise<void>>;
  /** The last of them that runs alone, kept until every call that waited for it has begun, and how many wait. */
  last?: Promise<void> | undefined;
  waiting: number;
  /** Has the app's release() of the connection wait for them (`Kind.lent`), as `given` does. */
  readonly lent?: (() => void) | undefined;
  given?: unknown;
  /** Whether the connection was in a transaction of the app's as the last of the calls began: the client's own word holds one of Reylo's too. */
  inside?: boolean | undefined;
  /** The last refusal of the calls that were waiting, where the app may have opened the transaction itself. */
  undone?: TransactionError | undefined;
};

export type Level = {
  readonly client: Client;
  readonly parent?: Level | undefined;
  /** The transaction whose callback opened it, which may be one on another connection, until it ends. */
  caller?: Level | undefined;
  /** The order of its calls; none where each runs on a connection the client picks. */
  readonly queue?: Queue | undefined;
  /** Whether the app's own connection says it is in a transaction (`Kind.within`), once any earlier statements have run. */
  readonly within?: (() => boolean) | undefined;
  readonly guard?: Kind["guard"];
  /** The level of the app's own connection, where the app had opened a transaction on it before this one. */
  readonly app?: Level | undefined;
  /** A transaction's calls that have not settled. */
  readonly busy: Set<Promise<unknown>>;
  ended?: boolean;
  /** The error a failed statement ended the level with, and whether it ended the whole transaction. */
  dead?: { readonly error: unknown; readonly gone: boolean } | undefined;
};

/** The queue of each connection an app holds, so that two adapters over one share it. */
const queues = /* @__PURE__ */ new WeakMap<object, Queue>();
const queueOf = (connection: Client, lent: Kind["lent"]): Queue => {
  let queue = queues.get(connection);
  if (!queue) queues.set(connection, (queue = { calls: new Set(), waiting: 0, lent: lent && (() => lent(connection, queue!)) }));
  return queue;
};

/**
 * Has the app's own release() of the connection `c` wait for the calls made on it. The pool lends it
 * on at once, and most drivers take what is still sent on it, so that the rest of a transaction
 * would run among the next request's statements: its end would undo that request's writes, or its
 * writes be committed with them.
 */
export function holding(c: Client, queue: Queue): void {
  const { release } = c;
  if (!release || release === queue.given) return;
  // On a connection of mariadb's pool, end() and close() are its release() too.
  const swap = (from: unknown, to: unknown) => ["release", "end", "close"].forEach((name) => c[name] === from && Reflect.set(c, name, to));
  const ignore = () => {};
  let held: object | undefined;
  const given = (...args: unknown[]) => {
    const give = () => {
      held = undefined;
      c.off?.("error", ignore);
      swap(given, release);
      return release.apply(c, args);
    };
    // pg's release(true) closes the connection, and mariadb's callback API passes a function.
    if (!queue.calls.size || (args[0] && typeof args[0] !== "function")) return give();
    if (!held) {
      const mine = (held = {});
      // pg's pool listens for a lost connection only once it has it back, and one nobody listens for ends the process.
      c.on?.("error", ignore);
      void Promise.all(queue.calls).then(() => held === mine && give());
    }
    // An app that awaits it, or its callback, waits for none of them: one may never end, or be the caller itself.
    return Promise.resolve().then(args.pop() as (() => void) | undefined);
  };
  swap(release, given);
  // As the connection gives it back: a proxy may bind it.
  queue.given = c.release;
}

/** The transaction whose callback is running, where the runtime can say (Node, Bun, a Worker with nodejs_compat, and Vercel's Edge runtime, which has the class as a global). */
type Storage = { run<T>(level: Level, f: () => T): T; getStore(): Level | undefined };
let storage: Storage | undefined | null = null;
const running = (): Storage | undefined => {
  if (storage === null) {
    try {
      const { process, AsyncLocalStorage } = globalThis as any;
      const Local = process?.getBuiltinModule?.("node:async_hooks")?.AsyncLocalStorage ?? AsyncLocalStorage;
      storage = Local && (new Local() as Storage);
    } catch {
      storage = undefined;
    }
  }
  return storage!;
};

/** Runs `f` as no part of the transaction whose callback it was asked in. */
export const outside = <T>(f: () => T): T => (storage ? storage.run(undefined as never, f) : f());

/** Refuses a call on a level that has ended, or that a failed statement ended. */
export function alive(level: Pick<Level, "ended" | "dead">): void {
  if (level.ended) throw new TransactionError("This transaction has ended: await each call on it inside its callback.");
  if (level.dead) throw new TransactionError("A statement failed in this transaction, which ended it. Run a statement that may fail with tx.try().", { cause: level.dead.error });
}

const INSIDE = "This call was made inside a transaction on its own connection. Make it on the tx that transaction's callback is given.";
const pastEnd = () => new TransactionError("This call waited past the end of its transaction.");

/** Whether a call on `queue` made while `own` runs would wait for `own` itself, or for the one it was opened in. */
const waitsForItself = (own: Level | undefined, queue: Queue): boolean =>
  !!own && ((own.parent?.queue === queue && !own.ended) || waitsForItself(own.parent, queue) || (own.caller !== own.parent && waitsForItself(own.caller, queue)));

/**
 * `run`, in its turn on the level's connection: an `alone` one once every call made before it has
 * ended (or the last alone, where it is not `after` them all), and any other once the last alone has. The wait lasts no longer than `signal` does. With
 * nothing to wait for it begins at once, so that what the app calls on the connection next, its own
 * rollback() too, follows it; and those that waited for one call begin together as it ends, before
 * the app can act on its end.
 */
export async function inTurn<T>(level: Level, alone: boolean, run: () => Promise<T>, signal?: AbortSignal, after = alone): Promise<T> {
  const { queue, within } = level;
  if (!queue) return run();
  if (waitsForItself(storage?.getStore(), queue)) throw new TransactionError(INSIDE);
  const before = after ? [...queue.calls] : queue.last ? [queue.last] : [];
  const { undone } = queue, inside = (!before.length || queue.inside) && within?.();
  let end!: () => void;
  const mine = new Promise<void>((resolve) => (end = resolve));
  queue.lent?.();
  queue.calls.add(mine);
  if (alone) queue.last = mine;
  // A call made as those that waited are about to begin waits too, or it would overtake them.
  const clear = () => void (queue.waiting || queue.calls.has(queue.last!) || (queue.last = undefined));
  const leave = () => {
    queue.calls.delete(mine);
    clear();
    end();
  };
  if (before.length) {
    const turn: Promise<unknown> = before.length > 1 ? Promise.all(before) : before[0]!;
    const begun = () => (queue.waiting--, clear());
    queue.waiting++;
    try {
      // As many steps with a signal as without, so that calls which waited for one another's end keep their order.
      await (signal ? checkedOut(turn, signal, () => {}) : turn.then(() => {}));
    } catch (aborted) {
      // Its place waits on, so that no later call overtakes the ones before it.
      void turn.then(begun).then(leave);
      throw aborted;
    }
    begun();
  }
  try {
    alive(level);
    const app = level.app ?? (before.length && inside ? level : undefined);
    // Nothing is awaited between the last look and the statement: sent after the app's rollback, it would commit by itself.
    const ready = app?.guard?.(true);
    for (let wait; (wait = ready?.()); ) await wait;
    if (signal?.aborted) throw signal.reason;
    if (queue.undone !== undone) throw queue.undone;
    if (app && !app.within!()) throw pastEnd();
    queue.inside = inside;
    return await run();
  } finally {
    leave();
  }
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
  throw new TypeError(`This reylo() takes ${d.label}, and was given ${took ? `a ${took}` : String(client)}. Import its driver's reylo(), such as reylo/adapters/pg, and pass the driver's client.`);
}

/** What a statement of Reylo's own returns on `client`, one value. */
const asked = (d: Driver, client: Client) => (text: string) => d.run!(client, { dialect: d.dialect, sql: text, bare: 1, params: [], row: (v) => v[0] }, { text, values: [], marks: undefined }).then((rows) => rows[0]);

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

/** The methods of every adapter whose client answers through a promise. `batch` runs bound queries as one batch of the driver's own, which waits its turn on the connection as a transaction does. */
export function adapt(kind: Kind, client: Client, batch?: (queries: any) => Promise<unknown[]>): any {
  check(kind.driver, client);
  const level: Level = { client, busy: new Set(), queue: kind.begin && !kind.pool?.(client) ? queueOf(kind.connection?.(client) ?? client, kind.lent) : undefined, within: kind.within && (() => kind.within!(client)), guard: kind.guard };
  const own = methods(kind, level);
  // One of Reylo's own drivers has none, and is the driver's client itself.
  return batch ? { ...own, batch: (queries: unknown) => inTurn(level, true, () => batch(queries)) } : own;
}

function methods(kind: Kind, level: Level): any {
  const { driver } = kind;
  const kept = <T>(call: Promise<T>): Promise<T> => {
    if (!level.parent) return call;
    // A transaction ends once its calls have, so that none is left running past its commit. The
    // caller holds the promise kept here, so that a failure nobody handles is reported as one.
    const own: Promise<T> = call.finally(() => level.busy.delete(own));
    level.busy.add(own);
    return own;
  };
  const run = (query: unknown, params?: unknown, options: Options = {}, trying = false): Promise<any> =>
    kept(
      traced(query, level.client, params, false, async (trace) => {
        const q = statementOf(query, driver);
        const { signal } = options;
        try {
          placed(q, params, options);
          const bound = encode(q, params);
          Object.assign(bound, { signal, trace });
          return materialize(q, await inTurn(level, (level.parent ? !kind.pipelines : !!kind.serial?.(level.client, q, bound)) || !!q.before, async () => {
            let sent = false;
            try {
              if (signal?.aborted) throw signal.reason;
              const { client } = level;
              const before = q.before?.(asked(driver, client), client, bound), ready = kind.guard?.(!!before);
              if (before) await before;
              for (let wait; (wait = ready?.()); ) await wait;
              if (signal?.aborted) throw signal.reason;
              sent = true;
              return await driver.run!(client, q, bound);
            } catch (error) {
              // A statement its driver cancelled fails with the signal's reason; any other error is its own.
              if (bound.taken && signal!.aborted && cancelled(error, signal!)) error = signal!.reason;
              // Reylo's own refusals are TypeErrors, of a value before it is sent or of a row the statement has returned.
              if (level.parent && sent && (!(error instanceof TypeError) || error === signal?.reason)) await fail(kind, level, error);
              else if (!level.parent) await refuseWaiting(kind, level, error, trying);
              throw error;
            }
          }, signal));
        } catch (error) {
          throw named(q, error);
        }
      }),
    );
  const transaction = <T>(f: (tx: any) => Promise<T>, trying?: Options, start?: Start): Promise<T> => kept(inTurn(level, true, () => open(kind, level, f, !!trying, start), (trying ?? start)?.signal, !trying || !!level.parent));
  const own = {
    // What reylo/better-auth reads: the database, and whether a transaction can stay open.
    "~kind": kind,
    run: (query: unknown, params?: unknown, options?: Options) => run(query, params, options),
    async try(query: unknown, params?: unknown, options?: Options) {
      try {
        // Where a failed statement ends its transaction, one whose error is handed back runs in a transaction of its own inside it, so that its caller can go on. A connection the app holds may be in one the app opened.
        return { value: await (kind.aborts && level.queue ? transaction((tx) => tx.run(query, params, options), options ?? {}) : run(query, params, options, true)) };
      } catch (error) {
        const read = options?.signal?.aborted && error === options.signal.reason ? undefined : kind.readError(error);
        if (!read) throw error;
        return { error: read };
      }
    },
    ...(kind.begin && { transaction: (f: (tx: any) => Promise<unknown>, start?: Start) => transaction(f, undefined, start) }),
  };
  return kind.own ? kind.own({ kind, level, methods: own, kept }) : own;
}

/** Marks what a failed statement ended, so that nothing runs outside the transaction it was meant for: a MySQL deadlock undoes it whole, and what follows would commit by itself. */
export async function fail(kind: Kind, level: Level, error: unknown): Promise<void> {
  const lost = kind.aborts ? 1 : ((await kind.lost?.(level.client, error)) ?? 0);
  if (!lost) return;
  let at = level;
  do at.dead ??= { error, gone: lost === 2 };
  while (lost === 2 && (at = at.parent!).parent);
  // The outermost's own connection may be in a transaction the app opened, lost with it.
  if (!at.parent) await refuseWaiting(kind, at, error, true);
}

/** The driver saw the app's transaction end. Calls already waiting on the connection belong to it, even if the app starts another before they run. */
export function appEnded(client: Client): void {
  const queue = queues.get(client);
  if (queue?.calls.size) queue.undone = pastEnd();
}

/** Refuses the calls waiting on the app's connection behind a statement that failed in a transaction, which the app may roll back before their turn comes; and wherever its error undid the whole of any transaction. */
export async function refuseWaiting(kind: Kind, { client, queue, within }: Level, error: unknown, trying: boolean): Promise<void> {
  if (!queue || queue.calls.size < 2) return;
  const undone = kind.undone?.(error);
  // Asked here, before the app has the error, its rollback can't be ahead of the answer.
  if (undone) queue.undone = undone;
  else if (!trying && (within ? within() : kind.serial && (await kind.lost?.(client, error)) === 0)) queue.undone = new TransactionError("This was not sent: a statement started before it in the same transaction failed.", { cause: error });
}

/** `f` in a transaction on the level's connection; where `trying`, one statement, which needs none on a connection that is in no transaction. */
async function open<T>(kind: Kind, level: Level, f: (tx: any) => Promise<T>, trying: boolean, start?: Start): Promise<T> {
  let tx: Level | undefined;
  const app = level.parent || trying ? level.app : level.within?.() ? level : undefined;
  const caller = running()?.getStore();
  const work = async (client: Client): Promise<T> => {
    const own: Level = (tx = { client, parent: level, app, caller, queue: { calls: new Set(), waiting: 0 }, busy: new Set() });
    const body = async () => await f(methods(kind, own));
    try {
      const result = await (running()?.run(own, body) ?? body());
      // A call the callback did not await is part of the transaction, and so is its failure.
      while (own.busy.size) for (const call of await Promise.allSettled(own.busy)) if (call.status === "rejected") throw call.reason;
      if (own.dead) throw new TransactionError("This transaction was rolled back: a statement in it failed, and its callback still returned. Run a statement that may fail with tx.try().", { cause: own.dead.error });
      return result;
    } finally {
      own.ended = true;
      // A timer set in the callback runs in its context for good, and may open the next.
      own.caller = undefined;
      await Promise.allSettled(own.busy);
    }
  };
  try {
    return await (level.parent ? kind.nest! : kind.begin!)(level.client, work, () => tx?.dead?.gone === true, trying, start);
  } catch (error) {
    if (level.parent && leftIn.delete(error as object)) level.dead ??= { error, gone: false };
    throw error;
  }
}

let savepoints = 0;
/** A connection's transaction in SQL: what opens it, what keeps it, and what undoes it. */
export const TRANSACTION = ["begin", "commit", "rollback"] as const;
/** The same once it is open. */
export const OPEN = [undefined, "commit", "rollback"] as const;
/** The same for one inside another. */
export const savepoint = (): readonly string[] => {
  const name = `reylo_${++savepoints}`;
  return [`savepoint ${name}`, `release savepoint ${name}`, `rollback to savepoint ${name}`, `release savepoint ${name}`];
};

/** The errors of nested transactions whose work is still there, which end the transaction around them: it would commit that work. */
const leftIn = /* @__PURE__ */ new WeakSet<object>();
const notUndone = (failed: unknown, error: unknown) => {
  const own = new TransactionError(`This nested transaction failed, and undoing it failed too, so the one around it is over: ${(failed as Error)?.message}`, { cause: error });
  leftIn.add(own);
  return own;
};

/** `f` between the statements that open a transaction, unless one is open, and keep or undo it. `broken` is told where the connection may be left inside it, its first statement or its last having failed; without it, a transaction that could not be undone is the call's error. */
export async function between<T>(say: (sql: string) => PromiseLike<unknown>, [start, keep, ...undo]: readonly (string | undefined)[], f: () => Promise<T>, gone: () => boolean, broken?: () => void): Promise<T> {
  try {
    if (start) await say(start);
  } catch (error) {
    // One that timed out on the client may have run on the server.
    broken?.();
    throw error;
  }
  try {
    const result = await f();
    if (keep) await say(keep);
    return result;
  } catch (error) {
    try {
      for (const sql of undo) await say(sql!);
    } catch (failed) {
      if (broken) broken();
      else if (!gone()) throw notUndone(failed, error);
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
  const sent = async () => {
    for (const item of items) {
      if (!item.q.before) continue;
      try {
        await item.q.before(asked(d, client), client, item.values);
        // Its values may have been written again.
        item.statement = statement(item.q, item.values);
      } catch (error) {
        throw named(item.q, error);
      }
    }
    return run(items.map((item) => item.statement));
  };
  return Promise.all(
    items.map(({ query, params, q, values }, i) =>
      traced(query, client, params, false, async (trace) => {
        const results = await (all ??= sent());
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
  /** A statement of Reylo's own, for a transaction. */
  readonly say?: (c: Client, sql: string) => unknown;
  /** The driver's own transaction, for a client that takes none in SQL (a Durable Object's storage). */
  readonly around?: <T>(c: Client, f: () => T) => T;
  /** What Reylo's own driver makes of the methods (src/own-methods.ts). */
  readonly own?: (tools: SyncTools) => any;
};

/** A level's methods, and what they are made with. `ready` refuses a call made beside an open transaction, or after its own has ended. */
export type SyncTools = { readonly kind: SyncKind; readonly client: Client; readonly level: SyncLevel; readonly methods: any; readonly ready: () => void };

export type SyncLevel = { /** Whether a transaction is open under it. */ open?: boolean; ended?: boolean; dead?: Level["dead"]; readonly parent?: SyncLevel | undefined };

/** The level of each connection, so that two adapters over one share it. */
const syncLevels = /* @__PURE__ */ new WeakMap<object, SyncLevel>();
const syncLevelOf = (client: Client): SyncLevel => {
  let level = syncLevels.get(client);
  if (!level) syncLevels.set(client, (level = {}));
  return level;
};

/** The methods of an adapter whose client answers at once, none of them a promise. */
export function adaptSync(kind: SyncKind, client: Client): any {
  check(kind.driver, client);
  return syncMethods(kind, client, syncLevelOf(client));
}

/** Marks a transaction that a statement's failure undid whole, with those around it. */
export function undoneWhole({ say }: SyncKind, client: Client, level: SyncLevel, error: unknown): void {
  if (level.parent && !(error instanceof TypeError || error instanceof TransactionError) && say && ended((sql) => say(client, sql))) for (let at: SyncLevel | undefined = level; at?.parent; at = at.parent) at.dead ??= { error, gone: true };
}

export function syncMethods(kind: SyncKind, client: Client, level: SyncLevel): any {
  const { driver, say, around } = kind;
  const ready = () => {
    // It would run inside the transaction open under this level, whose rollback would undo it.
    if (level.open) throw new TransactionError(INSIDE);
    alive(level);
  };
  const run = (query: unknown, params?: unknown): unknown =>
    traced(query, client, params, true, (trace) => {
      const q = statementOf(query, driver);
      try {
        ready();
        const bound = encode(q, params);
        bound.trace = trace;
        return materialize(q, driver.sync!(client, q, bound));
      } catch (error) {
        undoneWhole(kind, client, level, error);
        throw named(q, error);
      }
    });
  const own = {
    "~kind": kind,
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
    transaction(f: (tx: any) => unknown, start?: Start): unknown {
      ready();
      const tx: SyncLevel = { parent: level };
      const body = () => {
        level.open = true;
        try {
          const result = f(syncMethods(kind, client, tx)) as { then?: unknown };
          if (typeof result?.then === "function") {
            (result as Promise<unknown>).then(() => {}, () => {});
            throw new TransactionError("This driver answers at once, and so does its transaction: its callback returned a promise, so it was rolled back. Pass a function that is not async, and await nothing in it.");
          }
          if (tx.dead) alive(tx);
          return result;
        } finally {
          tx.ended = true;
          level.open = false;
        }
      };
      if (around) return around(client, body);
      const outermost = !level.parent && opened((sql) => say!(client, sql), start?.readOnly);
      const [first, keep, ...undo] = outermost ? OPEN : savepoint();
      if (first) say!(client, first);
      try {
        const result = body();
        say!(client, keep!);
        return result;
      } catch (error) {
        try {
          for (const sql of undo) say!(client, sql!);
        } catch (failed) {
          if (!outermost && !tx.dead?.gone) {
            const own = notUndone(failed, error);
            if (level.parent) level.dead ??= { error: own, gone: false };
            throw own;
          }
        }
        throw error;
      }
    },
  };
  return kind.own ? kind.own({ kind, client, level, methods: own, ready }) : own;
}

/**
 * What opens a transaction on SQLite: one that takes the write lock at once, waiting for it as long as
 * the connection waits for any. A plain `begin` takes it at the first write, and once the
 * transaction has read, SQLite refuses that write at once where another connection has written since.
 * Inside a transaction, SQLite takes the lock for that one, then refuses the statement.
 */
export const IMMEDIATE = "begin immediate";
const says = (error: unknown, what: RegExp): boolean => what.test(String((error as Error | undefined)?.message));
/** Whether SQLite refused `IMMEDIATE` since the connection is in a transaction, which holds the write lock now. */
export const isInside = (error: unknown): boolean => says(error, /within a transaction/);
/** Whether Turso's engine refused it since the file can't be written, where SQLite opens a transaction that reads. */
export const readsOnly = (error: unknown): boolean => says(error, /readonly/i);

/** Opens a transaction on SQLite, or says the connection is in one already. */
export const opened = (say: (sql: string) => unknown, readOnly = false): boolean => {
  // One that only reads takes no write lock, so it holds up no writer.
  if (readOnly) return begun(() => say("begin"));
  try {
    say(IMMEDIATE);
    return true;
  } catch (error) {
    if (readsOnly(error)) return begun(() => say("begin"));
    if (isInside(error)) return false;
    throw error;
  }
};

/** Whether SQLite took a `begin`, which it refuses inside a transaction. */
const begun = (begin: () => unknown): boolean => {
  try {
    begin();
    return true;
  } catch {
    return false;
  }
};

/** Whether SQLite has undone the open transaction whole, as it does on a full disk or a trigger's `raise(rollback)`: it takes a `begin` only where none is open. */
function ended(say: (sql: string) => unknown): boolean {
  if (!begun(() => say("begin"))) return false;
  say("rollback");
  return true;
}
