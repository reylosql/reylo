// The order of postgres.js's own queries on a transaction or a reserved connection of Reylo's
// Postgres driver (src/postgres.ts).
import type { AbortSignal, AnyClient } from "./definition.ts";
import { note, type Call } from "./scope.ts";

/** The queries of a transaction or a reserved connection that have been told to run, though they may wait for their turn yet. */
const started = /* @__PURE__ */ new WeakSet<object>();
/** Where the query class of postgres.js's keeps the signal each query was given, which postgres.js keeps to itself: a registered symbol, as the log's is (src/log-postgres.ts). */
const SIGNALS = /* @__PURE__ */ Symbol.for("reylo.signals");
/** Has every query of `query`'s class note its signal. */
export function noteSignals(query: AnyClient): void {
  const queries = Object.getPrototypeOf(query);
  if (queries[SIGNALS]) return;
  const signals = new WeakMap<object, AbortSignal>(), { signal } = queries;
  Object.defineProperty(queries, SIGNALS, { value: signals });
  queries.signal = function (this: AnyClient, by: AbortSignal | undefined) {
    if (by) signals.set(this, by);
    return signal.call(this, by);
  };
}
export const signalOf = (query: any): AbortSignal | undefined => query[SIGNALS]?.get(query);
/** Whether a method of postgres.js's made a query. */
export const isQuery = (made: any): made is AnyClient => typeof made?.handle === "function" && typeof made.watch === "function";
/** Whether a query has been told to run. */
export const toldToRun = (query: AnyClient): boolean => started.has(query) || !!query["executed"];
/**
 * Has a query of postgres.js's take its turn on the connection as it is told to run, in the order the
 * app wrote them, where a transaction inside this one would otherwise take it for its own and undo it
 * with the rest.
 */
export function inTurn(query: AnyClient, call: Call): AnyClient {
  const { handle, cancel, join } = Object.getPrototypeOf(query);
  query["handle"] = () => {
    if (started.has(query) || query["executed"]) return;
    started.add(query);
    call(async () => {
      if (query["settled"]) return;
      handle.call(query);
      // A cursor's pages come as its loop asks for them, which may run others between them.
      if (!query["cursorFn"]) await query["watch"](() => {}, note);
    }).catch((error) => query["settled"] || query["reject"](error));
  };
  // One that waits for its turn yet is rejected at once, as postgres.js rejects one it is still to send.
  query["cancel"] = () => {
    const cancelled = cancel.call(query);
    if (started.has(query) && !query["executed"]) handle.call(query);
    return cancelled;
  };
  // Another query, made of this one.
  if (join) query["join"] = (items: Iterable<AnyClient>) => {
    const joined = inTurn(join.call(query, items), call);
    // Those it is made of run with it.
    for (const one of items) if (isQuery(one)) started.add(one);
    return joined;
  };
  return query;
}
/** A query as postgres.js made it, for a stream, which has the turn itself. */
export function outOfTurn(query: AnyClient): AnyClient {
  delete query["handle"];
  delete query["cancel"];
  delete query["join"];
  started.add(query);
  return query;
}
