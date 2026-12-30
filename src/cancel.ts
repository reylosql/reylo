// A statement under way, and the app's signal that cancels it.
import type { AbortSignal as Signal } from "./definition.ts";

/**
 * `running`, with `cancel` run once if `signal` aborts before it settles: the driver's own way of
 * cancelling the statement it sent. The listener is removed once `running` settles, so a signal
 * that outlives many statements holds none of them, and the result waits for a cancel that
 * started to finish.
 */
export function whileRunning<T>(running: Promise<T>, signal: Signal | undefined, cancel: () => unknown): Promise<T> {
  if (signal === undefined) return running;
  let cancelling: Promise<unknown> | undefined;
  const abort = () => {
    try {
      // A cancel that fails leaves the statement to finish as it would have.
      cancelling = Promise.resolve(cancel()).catch(() => {});
    } catch {}
  };
  if (signal.aborted) abort();
  else signal.addEventListener("abort", abort, { once: true });
  const settle = () => {
    signal.removeEventListener("abort", abort);
    return cancelling;
  };
  return running.then(
    async (value) => (await settle(), value),
    async (error) => {
      await settle();
      throw error;
    },
  );
}

/**
 * A connection a pool or a wrapper hands out, waited for no longer than `signal` lasts: aborted
 * first, it rejects with the signal's reason, and the connection, once it comes, goes straight back
 * through `giveBack`, having run nothing.
 */
export function checkedOut<T>(getting: PromiseLike<T>, signal: Signal | undefined, giveBack: (connection: T) => unknown): Promise<T> {
  const got = Promise.resolve(getting);
  if (signal === undefined) return got;
  return new Promise<T>((resolve, reject) => {
    let gone = false;
    const abort = () => {
      gone = true;
      reject(signal.reason);
    };
    if (signal.aborted) abort();
    else signal.addEventListener("abort", abort, { once: true });
    got.then(
      (connection) => {
        signal.removeEventListener("abort", abort);
        if (!gone) return resolve(connection);
        try {
          Promise.resolve(giveBack(connection)).catch(() => {});
        } catch {}
      },
      (error) => {
        signal.removeEventListener("abort", abort);
        reject(error);
      },
    );
  });
}

/** A query of postgres.js's or Bun.sql's, sent now. Either sends one only once it is awaited, which could be after a rollback the app sends at once. */
export const going = (query: any): PromiseLike<any> => (query.execute?.(), query);

/** One signal for two, either of which may be missing. */
export const either = (a: Signal | undefined, b: Signal | undefined): Signal | undefined => (a && b && a !== b ? (globalThis as unknown as { AbortSignal: { any(of: readonly Signal[]): Signal } }).AbortSignal.any([a, b]) : (a ?? b));
