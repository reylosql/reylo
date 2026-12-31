// What Reylo's own drivers know of a transaction, or of a connection the app holds: what is open on
// it, and which errors came from its database.
import { TransactionError } from "./adapter.ts";
import type { AbortSignal, AnyClient } from "./definition.ts";
import { checkedOut } from "./cancel.ts";
import type { Halt, Watch } from "./transactions.ts";

/** Runs `f`, which sends one statement of the app's own, in its turn on the connection and as one of the transaction's calls. An `alone` one waits for those before it, and those after it wait for it. `signal` ends the wait. */
export type Call = <T>(f: (connection: AnyClient) => Promise<T>, alone?: boolean, signal?: AbortSignal) => Promise<T>;

/** Something open on a connection until its app is done with it: a stream, or a transaction. */
type Opened = {
  /** What to say where the work around it is committed while this is open, or undefined where it just ends. */
  readonly unended?: string;
  /** Whether it ends by itself, as a transaction with a function does. */
  readonly itself?: boolean;
  /** Ends it, for `reason` where what is around it failed. */
  end(reason?: unknown): unknown;
};

export class Scope {
  /** Why nothing may run there now. */
  #why: string[] = [];
  /** Why nothing may run there again. */
  gone: string | undefined;
  /** Why no transaction of Reylo's may begin there now: it would wait for a savepoint of the driver's own. */
  savepoints = 0;
  /** The calls that have not settled. */
  busy: ReadonlySet<Promise<unknown>> | undefined;
  /** Runs `f` on the connection after everything asked before it, though nothing else may be asked any more. */
  last: ((f: (connection: AnyClient) => Promise<unknown>) => Promise<unknown>) | undefined;
  /** The statements written in place, to tell whether each ran. */
  watch: Watch | undefined;
  /** When a transaction handed over has ended. */
  over: Promise<unknown> | undefined;
  readonly #open = new Set<Opened>();
  /** Whether its calls share one connection. A client's own don't: each takes one of the pool's. */
  readonly #shared: boolean;
  constructor(shared: boolean) {
    this.#shared = shared;
  }
  /** Refuses a call that can't run now, and a transaction (`alone`) that would wait for ever. */
  free(alone = false): void {
    const why = this.gone ?? this.#why.at(-1) ?? (alone && this.savepoints ? SAVEPOINT : undefined);
    // Postgres.js's own code for a connection used after it was given back.
    if (why) throw Object.assign(new TransactionError(why), this.gone && { code: "UNSAFE_TRANSACTION" });
  }
  /** Notes that `one` is open, from when it was asked for, and refuses what is asked meanwhile with `why`: it would wait for `one`, and `one` for the code that asks. Gives what notes its end. */
  take(one: Opened, why?: string): () => void {
    if (!this.#shared) return () => {};
    this.#open.add(one);
    if (why) this.#why.push(why);
    return () => {
      if (this.#open.delete(one) && why) this.#why.splice(this.#why.lastIndexOf(why), 1);
    };
  }
  /** What is open that has to be ended first. */
  unended(): string | undefined {
    for (const { unended } of this.#open) if (unended) return unended;
    return undefined;
  }
  /** Whether nothing is open that the app has to end. */
  get idle(): boolean {
    for (const { itself } of this.#open) if (!itself) return false;
    return true;
  }
  /** Ends what the app would have to, the last first, and with a `reason` what would end by itself too. */
  async finish(reason?: unknown): Promise<void> {
    // Each is told before any is waited for: one may wait for another.
    await Promise.all([...this.#open].reverse().map(async (one) => (!one.itself || reason !== undefined) && one.end(reason)).map((ended) => ended.catch(() => {})));
  }
  /** Waits for the calls made that nobody awaited, and fails as the first of them did. */
  async quiet(): Promise<void> {
    while (this.busy?.size) for (const call of await Promise.allSettled(this.busy)) if (call.status === "rejected") throw call.reason;
  }
}

const scopes = /* @__PURE__ */ new WeakMap<object, Scope>();
/** The scope of what the app was handed. */
export const scopeOf = (handed: object): Scope | undefined => scopes.get(handed);
export const scoped = <T extends object>(handed: T, scope: Scope): T => (scopes.set(handed, scope), handed);

const ours = /* @__PURE__ */ new WeakSet<object>();
/** Notes that an error came from a call of Reylo's, where the app's own code may fail with the same code. */
export const note = (error: unknown): never => {
  if (typeof error === "object" && error !== null) ours.add(error);
  throw error;
};
export const noted = <T>(call: Promise<T>): Promise<T> => call.catch(note);
export const isOurs = (error: any): boolean => ours.has(error) || ours.has(error?.cause);

export const STREAMING = "A stream is still being read on this connection, and nothing else can run there until it ends. Read it to its end first, or run this on the client.";
export const HELD = "A transaction opened inside this one has not ended. Run this on that one, or end it first.";
const SAVEPOINT = "A savepoint of this transaction is still open. Open this one on the client its function was given.";
const CUT = "The transaction this stream was read in ended before the stream did, so its rows stop here.";
export const GIVEN_BACK = "This connection was given back to the pool.";

/** What gives a reserved connection back, once: `release()`, and the end of a scope. What is open on it ends first. */
export function givingBack(scope: Scope, back: () => unknown): Record<PropertyKey, () => unknown> {
  const release = (): void => {
    if (scope.gone) return;
    scope.gone = GIVEN_BACK;
    scope.idle ? back() : void scope.finish().then(back);
  };
  return { release, ...(Symbol.dispose && { [Symbol.dispose]: release, [Symbol.asyncDispose]: async () => release() }) };
}

/** Rows whose loop hears of it when what they are read in ends before they do, and what ends them. `make` is given what ends them. */
export function cuttable(make: (end: () => Promise<unknown>) => AsyncGenerator<any, void, undefined>): AsyncGenerator<any, void, undefined> {
  let cut: unknown, whole = false;
  const end = async (reason?: unknown) => {
    if (!whole) cut = reason ?? new TransactionError(CUT);
    await rows.return();
  };
  const rows = make(end);
  const told = async (next: Promise<IteratorResult<any, void>>) => {
    const result = await next;
    if (!result.done) return result;
    if (cut !== undefined && !whole) throw ((whole = true), cut);
    whole = true;
    return result;
  };
  return {
    next: () => told(rows.next()),
    return: () => ((whole = true), rows.return()),
    throw: (error) => ((whole = true), rows.throw(error)),
    [Symbol.asyncIterator]() {
      return this;
    },
    ...(Symbol.asyncDispose && { [Symbol.asyncDispose]: async () => void ((whole = true), await rows.return()) }),
  } as AsyncGenerator<any, void, undefined>;
}

/** A connection for a stream, how it is given back, with the error the stream ended with where it did, and how a statement on it is stopped, where closing the connection is no way to. */
export type Lend = (signal: AbortSignal | undefined, end: () => Promise<unknown>) => Promise<{ readonly on: AnyClient; give(done: boolean, error?: unknown): unknown; /** Has what is asked from now on wait for the stream's end, where it was refused. */ free?(): void; readonly halt?: Halt | undefined }>;

/** The connection of a transaction, or one the app holds, as a stream's until it ends. */
export const lendTurn = (call: Call, scope: Scope, halt?: Halt): Lend => async (signal, end) => {
  const over = Promise.withResolvers<void>(), got = Promise.withResolvers<AnyClient>();
  const turn = call(async (c) => (got.resolve(c), await over.promise), true, signal);
  // Once it has asked: what is asked after it would wait for it.
  const free = scope.take({ end }, STREAMING);
  turn.catch(got.reject);
  try {
    const on = await checkedOut(got.promise, signal, () => over.resolve());
    return {
      on,
      halt,
      free,
      async give(_, error) {
        free();
        error === undefined ? over.resolve() : over.reject(error);
        await turn.catch(() => {});
      },
    };
  } catch (error) {
    free();
    throw error;
  }
};
