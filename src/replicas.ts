// Read replicas for Reylo's own drivers: which server a query runs on.
//
// A query goes to a replica only where Reylo's analysis says it only reads, which counts what the
// functions it calls do. A statement written in place has no analysis, so it runs on the primary,
// as every transaction does.
//
// A replica trails its primary, by a millisecond or by minutes. So that no read misses a write that
// had committed when it was made, by this process or by any other, the primary is asked where it
// stands and the replica whether it has got there, right before the statement and on its
// connection. A read the replica can't answer in time runs on the primary. `staleReads: true`
// drops both questions.
import { checkedOut } from "./cancel.ts";
import type { AbortSignal, AnyClient } from "./definition.ts";
import { codeOf, later, unreachable } from "./lost.ts";

type Methods = Record<string, any>;
/** A connection to a replica, taken for as long as what runs on it does. */
export type Lease = { readonly client: AnyClient; readonly methods: Methods; release(broken?: boolean): void };
export type Standby = { readonly client: AnyClient; readonly methods: Methods; readonly lease: () => Promise<Lease>; skipUntil?: number };

/** How a database's servers say how far they are. */
export type Progress = {
  /** Where the primary stands now, or undefined where it can't say. */
  position(primary: AnyClient): Promise<string | undefined>;
  /** Whether the server a connection is on has reached `position`, waiting for it a moment. It is sent at once, so that a statement sent next runs after it. */
  reached(connection: AnyClient, position: string): Promise<boolean>;
};

/** How long a replica is waited for, in milliseconds: past it the primary answers sooner. */
export const WAIT_MS = 50;
/** How long one that says nothing at all is, for a connection and for how far it is: a server that vanished closes none of its connections. */
const SILENT_MS = 1000;
const heard = <T>(answer: Promise<T>, late?: (answer: T) => unknown): Promise<T> =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(Object.assign(new Error("The replica did not answer."), { code: "ETIMEDOUT" }));
      if (late) answer.then(late, () => {});
    }, SILENT_MS);
    answer.then(resolve, reject).finally(() => clearTimeout(timer));
  });
/** How long a replica that could not be reached is passed over. */
const SKIP_MS = 5000;
/** And one that was too far behind, so that not every read waits to find that out. */
const BEHIND_MS = 1000;
/** The errors of a statement a standby cancelled to go on replaying, or that only the primary runs. */
const REFUSED = new Set(["40001", "25006", "0A000", "55000"]);

const warned = new Set<string>();
const warn = (message: string) => {
  if (warned.has(message)) return;
  warned.add(message);
  (globalThis as any).process?.emitWarning?.(message, { code: "REYLO_REPLICA" });
};

/** Asks `ask` once for all the calls waiting: one made while an answer is on its way waits for the next, which is asked after it. */
function shared<T>(ask: () => Promise<T>): () => Promise<T> {
  let now: Promise<T> | undefined, next: Promise<T> | undefined;
  const start = () => {
    const mine = (now = ask());
    const clear = () => void (now === mine && (now = undefined));
    mine.then(clear, clear);
    return mine;
  };
  return () => (!now ? start() : (next ??= now.then(() => {}, () => {}).then(() => ((next = undefined), start()))));
}

/** Whether a replica was last found to answer nothing, so that nobody waits for it to close. */
export const silent = (r: { skipUntil?: number }): boolean => (r.skipUntil ?? 0) > performance.now();

/** `primary`'s methods, with each query that only reads run on a replica, in turn. `choosing` holds each call that has no server yet, which closing the client has to wait for: neither pool has heard of it. */
export function replicated(client: AnyClient, primary: Methods, replicas: readonly Standby[], progress: Progress, stale: boolean, choosing = new Set<Promise<void>>()): Methods {
  /** Notes a call that is choosing, and gives what notes that it has chosen, which counts once the call has had the time to ask that server. */
  const choose = (): (() => void) => {
    const { promise, resolve } = Promise.withResolvers<void>();
    choosing.add(promise);
    return () => void later(() => (choosing.delete(promise), resolve()), 0);
  };
  let turn = 0;
  const pick = (): Standby | undefined => {
    const now = performance.now();
    for (let i = 0; i < replicas.length; i++) {
      const r = replicas[turn++ % replicas.length]!;
      if (!((r.skipUntil ?? 0) > now)) return r;
    }
    return undefined;
  };
  const position = shared(() => progress.position(client).catch(() => undefined));
  const known = async (signal?: AbortSignal): Promise<string | undefined> => {
    const at = await checkedOut(position(), signal, () => {});
    if (at === undefined) warn("The primary does not say how far it has written, so Reylo can't tell whether a replica holds every committed row, and every read runs on the primary. Pass staleReads: true to read replicas that may trail it.");
    return at;
  };
  /** Notes what an error says of a replica, or throws one that is the statement's own. */
  const missed = (r: Standby, error: unknown): void => {
    const lost = unreachable(error);
    if (!lost && !REFUSED.has(codeOf(error))) throw error;
    if (lost) r.skipUntil = performance.now() + SKIP_MS;
  };
  const on = (method: "run" | "try") => async (query: any, params?: unknown, options?: { signal?: AbortSignal }) => {
    const here = () => primary[method](query, params, options);
    const read = async (methods: Methods) => {
      const result = await methods[method](query, params, options);
      // try() hands an error back, one of the replica's own too.
      if (method === "try" && REFUSED.has(codeOf(result.error))) throw result.error;
      return result;
    };
    // One already aborted asks no server anything.
    const r = query?.readOnly === true && !options?.signal?.aborted ? pick() : undefined;
    if (!r) return here();
    const chosen = choose();
    try {
      if (stale) {
        chosen();
        return await read(r.methods);
      }
      const at = await known(options?.signal);
      if (at === undefined) return here();
      // One URL may name several servers, so the connection asked is the one that is read on.
      const c = await heard(r.lease(), (c) => c.release());
      let lost = false;
      try {
        // Sent together: the statement runs once the wait before it has ended.
        const there = progress.reached(c.client, at), answer = read(c.methods);
        answer.catch(() => {});
        if (await heard(there)) {
          chosen();
          return await answer;
        }
      } catch (error) {
        lost = unreachable(error);
        throw error;
      } finally {
        c.release(lost);
      }
      r.skipUntil = performance.now() + BEHIND_MS;
    } catch (error) {
      if (options?.signal?.aborted) throw error;
      missed(r, error);
    } finally {
      chosen();
    }
    return here();
  };
  /** A connection of a replica's that holds every committed row, or undefined where none does. */
  const ready = async (signal?: AbortSignal): Promise<Lease | undefined> => {
    const chosen = choose();
    let r: Standby | undefined, c: Lease | undefined;
    try {
      r = pick();
      const at = r && !stale ? await known(signal) : undefined;
      if (!r || (!stale && at === undefined)) return undefined;
      c = await heard(r.lease(), (c) => c.release());
      if (stale || (await heard(progress.reached(c.client, at!)))) return c;
      r.skipUntil = performance.now() + BEHIND_MS;
      c.release();
    } catch (error) {
      c?.release(true);
      if (!r || signal?.aborted) throw error;
      missed(r, error);
    } finally {
      chosen();
    }
    return undefined;
  };
  /** One that only reads runs whole on a replica. Its callback runs once: nothing it did is done again on the primary. */
  const transaction = async (f: (tx: any) => unknown, start?: { readOnly?: boolean; signal?: AbortSignal }) => {
    const c = start?.readOnly ? await ready(start.signal) : undefined;
    if (!c) return primary["transaction"](f, start);
    let begun = false, lost = false;
    try {
      return await c.methods["transaction"]((tx: any) => ((begun = true), f(tx)), start);
    } catch (error) {
      lost = unreachable(error);
      if (begun || !(lost || REFUSED.has(codeOf(error)))) throw error;
    } finally {
      c.release(lost);
    }
    return primary["transaction"](f, start);
  };
  /** A statement written in place says nothing of whether it writes, so its rows come from the primary. */
  const stream = async function* (query: any, ...rest: unknown[]) {
    const signal = (rest[1] as { signal?: AbortSignal } | undefined)?.signal, c = query?.readOnly === true && !signal?.aborted ? await ready(signal) : undefined;
    let done = false, given = false;
    const give = (broken: boolean) => void (given || ((given = true), c?.release(broken)));
    // The loop may be between two rows, and never ask for the next. The stream hears of it first, and stops what runs.
    const abort = () => queueMicrotask(() => give(true));
    signal?.addEventListener("abort", abort, { once: true });
    try {
      yield* (c ? c.methods : primary)["stream"](query, ...rest);
      done = true;
    } finally {
      signal?.removeEventListener("abort", abort);
      give(!done);
    }
  };
  return { ...primary, run: on("run"), try: on("try"), transaction, ...(primary["stream"] && { stream }) };
}
