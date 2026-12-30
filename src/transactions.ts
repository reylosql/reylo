// sql.transaction() of Reylo's own drivers: its options, and the transaction an app ends itself,
// which `using` rolls back where its scope is left without a commit().
import { TransactionError, type Start } from "./adapter.ts";
import type { AbortSignal } from "./definition.ts";
import { jitter, lost } from "./lost.ts";
import { HELD, isOurs, scopeOf, type Scope } from "./scope.ts";

export type IsolationLevel = "read uncommitted" | "read committed" | "repeatable read" | "serializable";
const LEVELS: readonly string[] = ["read uncommitted", "read committed", "repeatable read", "serializable"];

/** What a transaction takes, on Postgres and MySQL. */
export type TransactionOptions = {
  /** What the transaction sees of others that commit while it runs. The database's own default where it's left out. */
  readonly isolationLevel?: IsolationLevel | undefined;
  /** `true` for a transaction that only reads: the database refuses a write in it, and it runs on a replica where there are any. */
  readonly readOnly?: boolean | undefined;
  /** Rolls the transaction back when it aborts, and cancels the query it is running. */
  readonly signal?: AbortSignal | undefined;
};
/** And what one with a callback takes, which can run again. */
export type Retries = {
  /** How many times to run the callback again after the database gave the transaction up: a serialization failure, a deadlock, or a connection lost before the commit was sent. 0 by default. */
  readonly retries?: number | undefined;
};
/** What ends where a `using` or `await using` scope is left. Interfaces, since a project whose `lib` has neither would have the whole of a type joined with an unknown one be `any`. */
export interface Ends extends Disposable {}
export interface EndsAsync extends AsyncDisposable {}
/** What a transaction the app ends itself has beside its methods. */
export interface Held extends EndsAsync {
  /** Commits the transaction. */
  commit(): Promise<void>;
  /** Undoes the transaction. */
  rollback(): Promise<void>;
}

/** What a transaction gives back: a list of statements, their results. */
export type Given<T> = T extends readonly PromiseLike<unknown>[] ? { -readonly [K in keyof T]: Awaited<T[K]> } : T;

const codeOf = (error: any): string => String(error?.errno ?? "") + " " + String(error?.code ?? "");
/** Postgres's serialization_failure and deadlock_detected, and MySQL's deadlock: each undid the whole transaction, so running it again repeats nothing. */
const GAVE_UP = /^\S* (40001|40P01)$|^1213 /;
const gaveUp = (error: any): boolean => GAVE_UP.test(codeOf(error)) || (error instanceof TransactionError && GAVE_UP.test(codeOf(error.cause)));

/** Refuses an option no transaction takes, and a level that is none, which is written into the statement. */
export function checked(options: any, nested: boolean, allowed: readonly string[]): any {
  for (const key of Object.keys(options)) {
    if (options[key] === undefined) continue;
    if (!allowed.includes(key)) throw new TypeError(`transaction() takes no option \`${key}\` here. It takes ${allowed.join(", ")}.`);
    if (nested && key !== "signal") throw new TypeError(`A transaction inside another takes no \`${key}\`: it is part of the one around it.`);
  }
  if (options.isolationLevel !== undefined && !LEVELS.includes(options.isolationLevel)) throw new TypeError(`${JSON.stringify(options.isolationLevel)} is no isolation level. They are ${LEVELS.join(", ")}.`);
  return options;
}

const ROLLBACK = Symbol("rollback");

/** How what a transaction is running is stopped. `ready` is what must be known before anything runs. */
export type Halt = { readonly ready?: (tx: any) => Promise<unknown>; readonly stop: (tx: any) => Promise<unknown> };

/** Refuses to commit a transaction that wrote a statement it never ran, since a lazy statement is easy to leave unawaited and the work would be lost without a word, or one with another still open in it. */
export const whole = (tx: any): void => {
  const mine = scopeOf(tx), text = mine?.watch?.forgotten(), open = mine?.unended();
  if (text) throw new TransactionError(`This transaction was rolled back: a statement in it was never awaited, so it never ran: ${text}`);
  if (open) throw new TransactionError(`This transaction was rolled back: ${open}`);
};
/** What a callback gives back: a list of statements runs, as begin() of postgres.js's runs one. */
export const given = async (result: unknown): Promise<any> => {
  const value = await result;
  return Array.isArray(value) && value.some((v) => typeof v?.then === "function") ? Promise.all(value) : value;
};

/** `methods`, whose transaction() takes options and may hand the transaction over. `scope` is of what they run on. */
export function transactions(methods: any, nested: boolean, allowed: readonly string[], halt: Halt, scope: Scope): any {
  const base: (f: (tx: any) => unknown, start: Start) => Promise<any> = methods.transaction;
  /**
   * One transaction. It is open on `scope` from when it is asked for, `held` where the app ends it
   * itself, and ends with what is around it. What is open in it as it ends, a stream or another
   * transaction, ends with it, whatever its own code is still doing.
   */
  const once = (options: any, f: (tx: any) => Promise<any>, held?: { end(): unknown }): Promise<any> => {
    const { retries: _, ...start } = options, { signal } = start;
    if (signal?.aborted) return Promise.reject(signal.reason);
    const { promise: gone, reject } = Promise.withResolvers<never>();
    gone.catch(() => {});
    let left: { reason: unknown } | undefined;
    const leave = (reason: unknown) => void ((left ??= { reason }), reject(reason));
    const going = () => {
      if (signal?.aborted) throw signal.reason;
      if (left) throw left.reason;
    };
    let begun = false;
    const running = base(async (tx) => {
      begun = true;
      const mine = scopeOf(tx)!;
      let stopping: Promise<unknown> | undefined;
      const stop = () => void (stopping = halt.stop(tx).then(() => {}, () => {}).then(() => leave(signal!.reason)));
      try {
        going();
        if (signal) {
          await halt.ready?.(tx);
          going();
          signal.addEventListener("abort", stop, { once: true });
        }
        // What it left open ends with it. Until the last call it made has ended, whether or not it waited for it, an abort is heard.
        const result = await Promise.race([f(tx).then(async (result) => (await mine.finish(), await mine.quiet(), result)), gone]);
        going();
        return result;
      } catch (error) {
        // Nothing in it can be kept.
        await mine.finish(left ? left.reason : error);
        await Promise.race([mine.quiet(), gone]).catch(() => {});
        throw error;
      } finally {
        signal?.removeEventListener("abort", stop);
        // A stop names the connection and not the statement, so nothing else runs there until it has landed: not the rollback, and not the next caller's.
        await stopping;
      }
    }, start);
    // Once it has asked: what is asked after it would wait for it.
    const free = held ? scope.take({ unended: "a transaction opened inside it never ended.", end: held.end }, HELD) : scope.take({ itself: true, end: leave });
    return new Promise((resolve, no) => {
      // Waiting for a connection lasts no longer than the signal does. One that comes later has nothing run on it.
      const early = () => void (begun || no(signal!.reason));
      signal?.addEventListener("abort", early, { once: true });
      // Noted before the app hears of it, which may ask for the next at once.
      const over = () => (free(), signal?.removeEventListener("abort", early));
      // The statement it stopped may say so first, as an error of the database's.
      running.then((result) => (over(), resolve(result)), (error) => (over(), no(signal?.aborted ? signal.reason : error)));
    });
  };
  const held = (options: any): Promise<any> =>
    new Promise((ready, failed) => {
      const { promise: ending, resolve: keep, reject: undo } = Promise.withResolvers<void>();
      ending.catch(() => {});
      let over: "committed" | "rolled back" | undefined, tx: any, failure = false;
      const ended = (how: NonNullable<typeof over>, act: () => void): Promise<void> => {
        if (over === how) return how === "committed" ? done : settled;
        // It is undone already, by an abort, a lost connection or a commit that failed.
        if (failure) return how === "committed" ? done : Promise.resolve();
        if (over) return Promise.reject(new TransactionError(`This transaction was ${over} already.`));
        over = how;
        act();
        return how === "committed" ? done : settled;
      };
      const commit = () =>
        ended("committed", () => {
          try {
            whole(tx);
            keep();
          } catch (error) {
            undo(error);
          }
        });
      const rollback = () => ended("rolled back", () => undo(ROLLBACK));
      const done: Promise<void> = once(options, async (own) => {
        tx = own;
        const more = { commit, rollback, [Symbol.asyncDispose]: () => (over ? settled : rollback()).catch(() => {}) };
        for (const key of Reflect.ownKeys(more)) Object.defineProperty(tx, key, { value: more[key as keyof typeof more], configurable: true, writable: true });
        scopeOf(tx)!.over = done;
        ready(tx);
        return ending;
      }, { end: rollback });
      /** The end of one rolled back, which is no error. */
      const settled = done.catch((error) => {
        if (error !== ROLLBACK) throw error;
      });
      settled.catch(() => {});
      done.catch((error) => ((failure = error !== ROLLBACK), failed(error)));
    });
  const transaction = async (...args: any[]): Promise<any> => {
    const f = args.find((arg) => typeof arg === "function");
    const options = checked(args.find((arg) => typeof arg === "object" && arg !== null) ?? {}, nested, allowed);
    if (!f) {
      if (options.retries) throw new TypeError("transaction() takes `retries` with a callback alone, which it can run again.");
      return held(options);
    }
    for (let attempt = 0; ; attempt++) {
      let running: Promise<unknown> | undefined, committing = false, thrown: unknown;
      try {
        return await once(options, async (tx) => {
          running = (async () => f(tx))();
          running.catch((error) => (thrown = error));
          const result = await given(running);
          whole(tx);
          committing = true;
          return result;
        });
      } catch (error) {
        // The connection's own loss, and not one the callback met elsewhere, whose work may be done. Lost with the commit on its way, it leaves nobody to say whether that landed.
        const gone = !committing && lost(error instanceof TransactionError ? error.cause : error) && (error !== thrown || isOurs(error));
        if (attempt >= (options.retries ?? 0) || !(gaveUp(error) || gone)) throw error;
        // The transaction ended under its callback, which may still have something to do.
        await running?.catch(() => {});
        // The other transaction may run on for a while: each wait is up to twice the one before.
        await new Promise((resolve) => setTimeout(resolve, 10 * 2 ** attempt * jitter()));
      }
    }
  };
  return { ...methods, transaction };
}

/** A statement that writes, by its first word. */
export const WRITES = /^\s*(?:insert|update|delete|replace|merge)\b/i;
/** Keeps each statement that writes as it is written, to tell at the transaction's end whether it ran. One written inside another is part of it. */
export class Watch {
  readonly #made: { readonly statement: any; readonly text: string }[] = [];
  readonly #inside = new WeakSet<object>();
  readonly #ran: (statement: any) => boolean;
  constructor(ran: (statement: any) => boolean) {
    this.#ran = ran;
  }
  /** Notes that `one` is part of another statement, which runs it. */
  within(one: unknown): void {
    this.#mark(one);
  }
  add(statement: object, strings: readonly string[], args: readonly unknown[]): void {
    for (const arg of args) this.#mark(arg);
    if (WRITES.test(strings[0]!)) this.#made.push({ statement, text: strings.join("…").replace(/\s+/g, " ").trim().slice(0, 100) });
  }
  #mark(arg: any): void {
    if (typeof arg !== "object" || arg === null) return;
    if (Array.isArray(arg)) for (const one of arg) this.#mark(one);
    else this.#inside.add(arg);
  }
  forgotten(): string | undefined {
    return this.#made.find(({ statement }) => !this.#inside.has(statement) && !this.#ran(statement))?.text;
  }
}
