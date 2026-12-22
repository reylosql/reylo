// The types of an adapter's methods, which each subpath's reylo() returns the ones of its client's
// from (src/adapters/).
import type { AbortSignal, Dialect } from "./definition.ts";
import type { BatchResults, BoundQuery, Cardinality, Given, Materialize, ParamsArg, Query, TryResult } from "./query.ts";

/** What `.run()` and `.try()` take after the parameters. */
export type RunOptions = {
  /** Cancels the statement when it aborts: the call then rejects with `signal.reason`, unless the database finished the statement first. */
  readonly signal?: AbortSignal | undefined;
};

/** The parameters, then the options: the parameters may be left out, as `{}` or `undefined` before options, when the statement takes none. */
export type RunArgs<Params> = {} extends Params ? [params?: Given<Params>, options?: RunOptions] : [params: Given<Params>, options?: RunOptions];

/** The databases whose queries an adapter takes, for the types alone: no value holds it. A function that takes one for a database takes no other database's. */
type Takes<D extends Dialect> = { readonly "~takes"?: (dialect: D) => void };

/** What runs a database's queries: an adapter, or a transaction of one. */
export interface Runner<D extends Dialect> extends Takes<D> {
  /**
   * Runs the query and resolves to its result: a list of rows, one row, one row or `null`, or
   * nothing, as the query's type says. It rejects with the driver's own error.
   */
  run<Params, Row, C extends Cardinality>(query: Query<Params, Row, C, D, any>, ...args: RunArgs<Params>): Promise<Materialize<Row, C>>;
  /**
   * Runs the query as `run` does, and resolves to `{ value }`, or to `{ error }` where the database
   * raised an error: its code from the database's own list, and the constraint, table or column it
   * names. Any other error rejects, as from `run`.
   *
   * Inside a transaction, that transaction carries on after the error: on Postgres, where a failed
   * statement would end it, the statement runs on a savepoint. A MySQL deadlock (`ER_LOCK_DEADLOCK`)
   * undoes the whole transaction, so there every later call on `tx` throws. In a transaction the
   * driver opened, throw on that error: MySQL would commit each later statement by itself.
   */
  try<Params, Row, C extends Cardinality, E>(query: Query<Params, Row, C, D, E>, ...args: RunArgs<Params>): Promise<TryResult<Materialize<Row, C>, E>>;
}

/**
 * A transaction, and an adapter that opens one: each subpath exports its own as `Transaction`, so
 * that a function which takes one takes the adapter too.
 */
export interface AsyncTransaction<D extends Dialect> extends Runner<D> {
  /**
   * Runs `f` in a transaction, on one connection: it commits when `f` returns, and rolls back when
   * `f` throws, and the call rejects with what it threw. Make each call on the `tx` it is given,
   * and await it.
   *
   * Inside a transaction it opens one within it, on a savepoint: where that one fails, the
   * transaction around it carries on.
   */
  transaction<T>(f: (tx: AsyncTransaction<D>) => Promise<T>): Promise<T>;
}

/** An adapter whose client runs several queries as one batch. */
export interface Batches<D extends Dialect> extends Takes<D> {
  /**
   * Runs the queries, each with its parameters bound (`query.bindParams(params)`), as one batch,
   * which commits all of them or none, and resolves to each one's result in their order.
   */
  batch<const Queries extends readonly Pick<BoundQuery<any, any, Cardinality, D>, "query" | "params">[]>(queries: Queries): Promise<BatchResults<Queries>>;
}

/** What runs queries on a client that answers at once: nothing here returns a promise. */
export interface SyncTransaction<D extends Dialect> extends Takes<D> {
  /** Runs the query and returns its result: a list of rows, one row, one row or `null`, or nothing, as the query's type says. It throws the driver's own error. */
  run<Params, Row, C extends Cardinality>(query: Query<Params, Row, C, D, any>, ...params: ParamsArg<Params>): Materialize<Row, C>;
  /** Runs the query as `run` does, and returns `{ value }`, or `{ error }` where the database raised an error. Any other error is thrown, as from `run`. */
  try<Params, Row, C extends Cardinality, E>(query: Query<Params, Row, C, D, E>, ...params: ParamsArg<Params>): TryResult<Materialize<Row, C>, E>;
  /**
   * Runs `f` in a transaction: it commits when `f` returns, and rolls back when `f` throws. Inside
   * a transaction it opens one within it, on a savepoint. `f` answers at once too, so it is no
   * async function.
   */
  transaction<T>(f: (tx: SyncTransaction<D>) => T extends PromiseLike<unknown> ? never : T): T;
}

/** The transactions Drizzle hands out, told apart by what each database's class alone has; `sync` is of a SQLite driver that answers at once. */
type DrizzleTransactions = {
  postgres: { rollback(): never; setTransaction(config: any): Promise<unknown> };
  mysql: { rollback(): never; execute(query: any): unknown; setTransaction?: never; get?: never };
  sqlite: { rollback(): never; get(query: any): unknown; all(query: any): PromiseLike<unknown> };
  sync: { rollback(): never; get(query: any): unknown; all(query: any): unknown[] };
};
/** A Drizzle database over the driver's client, or a transaction it hands out on `Of`, the driver's database. */
export type Drizzle<Client, Of extends keyof DrizzleTransactions> = { readonly $client: Client } | DrizzleTransactions[Of];
