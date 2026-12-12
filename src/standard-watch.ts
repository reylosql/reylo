// Standard Watch: a client that keeps a Standard Query's result live. The client is what runs a
// query again as the data changes, so it owns everything about watching one: the options a caller
// passes, the live handle it returns, and which queries it can watch at all. A query library calls
// it through `~standard.watch`, and reads its types through a carrier the client writes against
// `this` (`Types`): the library sets each query's input, output, cardinality and order there, and
// the client's `options`, `result` and `requires` are computed from them, as a type-level function.
//
// So the library defines no engine's concepts, and the client imposes nothing on another one: a
// client that compares results by position may refuse an unordered list at the type check, while a
// client that runs a query again on a timer takes any query. Like Standard Query, it is meant to be
// copied, so that a client implements it with no dependency.
import type { QueryModule } from "./execute.ts";
import type { StandardQueryV1 } from "./standard-query.ts";
import type { StandardTypedV1 } from "./standard.ts";

/**
 * The Standard Watch interface: a client that keeps a Standard Query's result live.
 *
 * @preview A new release may change it.
 */
export interface StandardWatchV1<D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect, T extends StandardWatchV1.Types = StandardWatchV1.Types> {
  /** The Standard properties. */
  readonly "~standard": StandardWatchV1.Props<D, T>;
}

export declare namespace StandardWatchV1 {
  /** The Standard Watch properties interface. */
  export interface Props<D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect, T extends Types = Types> {
    /** The version number of the standard. */
    readonly version: 1;
    /** The vendor name of the client. */
    readonly vendor: string;
    /** How the client watches a query. */
    readonly watch: Watch<D, T>;
  }

  /** The Standard Watch watch interface. */
  export interface Watch<D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect, T extends Types = Types> {
    /** The database whose queries the client watches. A query library refuses a query for another one. */
    readonly dialect: D;
    /**
     * Watches the query: runs it with the input, and keeps its result live in whatever form the
     * client gives (`Types["result"]`). The input is as the caller gave it, `undefined` when it was
     * left out, for the query's `encode`; the options are the client's own (`Types["options"]`),
     * `undefined` when they were left out.
     */
    subscribe(query: StandardQueryV1<unknown, unknown, D>, input: unknown, options: unknown): unknown;
    /** The client's types, read through `this` for each query (`Types`). */
    readonly types?: T | undefined;
  }

  /**
   * The client's types for one query. A client extends this interface, writing `options`,
   * `result` and, where it refuses some queries, `requires` from `this`'s query members, and a query
   * library reads them with the query's own (`Infer`):
   *
   * ```ts
   * interface PollTypes extends StandardWatchV1.Types {
   *   readonly options: { readonly every?: number };
   *   readonly result: AsyncIterable<this["output"]>;
   * }
   * ```
   */
  export interface Types {
    /** The query's input. */
    readonly input: unknown;
    /** The query's output. */
    readonly output: unknown;
    /** How many rows the query returns, `Cardinality` where it is not known. */
    readonly cardinality: StandardQueryV1.Cardinality;
    /** Whether the output is a list of rows: `true` where the cardinality is `"many"`, `boolean` where the query may return either, and, on a query that gives no cardinality, whether the output is an array. */
    readonly isList: boolean;
    /** Whether the query's order is total (`ordered: true`). */
    readonly ordered: boolean;
    /** The options the client takes after the input. */
    readonly options: unknown;
    /** What watching returns: the client's live handle. */
    readonly result: unknown;
    /**
     * What the client must also be to watch the query: `unknown` where it watches it, and an
     * object type whose one property's name says why where it does not, which the type check
     * shows as the property the client is missing.
     */
    readonly requires: unknown;
  }

  /** The client's types for the query `Q`: its `Types` with `Q`'s members set. */
  export type Infer<W extends StandardWatchV1, Q extends StandardTypedV1> = TypesOf<W> & Members<Q>;

  /** The options `W` takes for the query `Q`. */
  export type InferOptions<W extends StandardWatchV1, Q extends StandardTypedV1> = Infer<W, Q>["options"];

  /** What `W` returns for the query `Q`. */
  export type InferResult<W extends StandardWatchV1, Q extends StandardTypedV1> = Infer<W, Q>["result"];

  /** What `W` must also be to watch the query `Q`: `unknown` where it watches it. */
  export type InferRequires<W extends StandardWatchV1, Q extends StandardTypedV1> = Infer<W, Q>["requires"];

  /** The arguments a client's options take: optional where they can be left out. */
  export type OptionsArg<O> = [O] extends [never] ? [] : undefined extends O ? [options?: O] : {} extends O ? [options?: O] : [options: O];

  /** A query's members, as the client's types read them. */
  export type Members<Q extends StandardTypedV1> = {
    readonly input: StandardTypedV1.InferInput<Q>;
    readonly output: StandardTypedV1.InferOutput<Q>;
    readonly cardinality: CardinalityOf<Q>;
    readonly isList: QueryOf<Q> extends { readonly cardinality: infer C } ? ([C] extends ["many"] ? true : [C] extends ["one" | "maybeOne" | "none"] ? false : boolean) : OutputIsList<StandardTypedV1.InferOutput<Q>>;
    readonly ordered: QueryOf<Q> extends { readonly ordered: true } ? true : false;
  };

  /** A client's types, `Types` where it declares none. */
  type TypesOf<W extends StandardWatchV1> = W["~standard"]["watch"] extends { readonly types?: infer T } ? ([NonNullable<T>] extends [never] ? Types : NonNullable<T> extends Types ? NonNullable<T> : Types) : Types;

  /** Whether an output is a list: `true` where it is an array, `boolean` where it may be one or is not known. */
  type OutputIsList<O> = unknown extends O ? boolean : [Extract<O, readonly unknown[]>] extends [never] ? false : [O] extends [readonly unknown[]] ? true : boolean;

  /** A query's `~standard.query`, where it is a Standard Query. */
  type QueryOf<Q> = Q extends { readonly "~standard": { readonly query: infer M } } ? M : {};

  /** A query's cardinality, `Cardinality` where it is not known. */
  type CardinalityOf<Q> = QueryOf<Q> extends { readonly cardinality: infer C extends StandardQueryV1.Cardinality } ? C : StandardQueryV1.Cardinality;
}

/** The client's `~standard.watch`, where it can watch this statement. */
export function watcherOf(client: unknown, module: QueryModule, where: string): StandardWatchV1.Watch {
  const live = client as (StandardWatchV1 & { watch?: unknown }) | null | undefined;
  const standard = live?.["~standard"];
  const watch = standard?.watch;
  if (watch === null || typeof watch !== "object" || typeof watch.subscribe !== "function") {
    throw new TypeError(`${where}.watch() takes a client that watches queries, one with ~standard.watch (Standard Watch); this one has none: run the query with .run().`);
  }
  if (watch.dialect !== module.dialect) throw new TypeError(`${where}This query is written for ${module.dialect}, and the client watches ${String(watch.dialect)} queries.`);
  // A poller could repeat a write. Kyber's own watch checks the final SQL for side effects
  // and runs it read-only. It can take clauses, but never relax the check on the base statement.
  if (module.readOnly !== true) {
    const enforced = module.composed?.base.readOnly === true && module.dialect === "postgres" && standard?.vendor === "kybersql" && live?.watch === watch.subscribe;
    if (!enforced) throw new TypeError(`${where}.watch() takes a query that only reads, and this one may write, lock rows or call a volatile function, which each run would do again: run it with .run().`);
  }
  return watch;
}
