// A statement under way, and the app's signal that cancels it.
import type { AbortSignal } from "./execute.ts";

/**
 * `running`, with `cancel` run once if `signal` aborts before it settles: the driver's own way of
 * cancelling the statement it sent. The listener is removed once `running` settles, so a signal
 * that outlives many statements holds none of them, and the result waits for a cancel that
 * started to finish.
 */
export function whileRunning<T>(running: Promise<T>, signal: AbortSignal | undefined, cancel: () => unknown): Promise<T> {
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
