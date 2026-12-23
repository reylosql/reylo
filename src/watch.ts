// `db.watch()`: a query watched on a client that keeps its result live (src/standard-watch.ts).
import type { Dialect } from "./definition.ts";
import { MODULE } from "./query-internals.ts";
import type { Cardinality, Query, WatchArgs } from "./query.ts";
import type { StandardWatchV1 } from "./standard-watch.ts";
import type { Statement } from "./statement.ts";

/** An adapter whose client watches queries. */
export interface Watches<W extends StandardWatchV1> {
  /**
   * Watches the query: the parameters as `run` takes them, then the client's own options, and it
   * returns what the client returns. The client's types say what it takes and gives for this
   * query, and which queries it refuses.
   *
   * @preview A new release may change it.
   */
  watch<Params, Row, C extends Cardinality, D extends DialectOf<W>, Q extends Query<Params, Row, C, D>>(this: { readonly watch: unknown } & Requires<W, Q>, query: Q & Query<Params, Row, C, D>, ...args: WatchArgs<Params, StandardWatchV1.InferOptions<W, Q>>): StandardWatchV1.InferResult<W, Q>;
}
type DialectOf<W> = W extends StandardWatchV1<infer D> ? Extract<D, Dialect> : never;
/** What the client must also be to watch `Q`, which the adapter carries as its own. */
type Requires<W extends StandardWatchV1, Q extends Query<any, any, any, any>> = unknown extends StandardWatchV1.InferRequires<W, Q> ? unknown : W extends StandardWatchV1.InferRequires<W, Q> ? unknown : StandardWatchV1.InferRequires<W, Q>;

/** `watch()` on `client`, which owns everything about watching, so its own errors and its result pass through as they are. */
export function watching(client: unknown): any {
  const live = client as (StandardWatchV1 & { watch?: unknown }) | null | undefined;
  const standard = live?.["~standard"], watch = standard?.watch;
  if (typeof watch?.subscribe !== "function") throw new TypeError("watch() takes a client that watches queries, one with ~standard.watch (Standard Watch), and this one has none.");
  return (query: unknown, params?: unknown, options?: unknown) => {
    const q = (query as { [MODULE]?: Statement } | undefined)?.[MODULE], of = q?.source ?? "This query";
    if (!q) throw new TypeError("watch() takes a query, imported from its .sql file.");
    if (watch.dialect !== q.dialect) throw new TypeError(`${of} is written for ${q.dialect}, and this client watches ${watch.dialect} queries.`);
    // A poller could repeat a write. Kyber runs the final SQL read-only and clears session state
    // between runs, so it takes clauses, whose fragments the engine has not read, over a statement that only reads.
    const enforced = q.composed?.base.readOnly && q.dialect === "postgres" && standard!.vendor === "kybersql" && live!.watch === watch.subscribe;
    if (!q.readOnly && !enforced) throw new TypeError(`${of}: watch() takes a query that only reads, and this one may write, lock rows or call a volatile function, which each run would do again.`);
    return watch.subscribe(query as never, params, options);
  };
}
