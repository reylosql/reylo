// The object behind `import query from "./file.sql"`: the statement as data, for an adapter to run
// (src/adapter.ts), with its Standard Query and its columns for clauses. Its types come from the
// content mapper, and its values from the module a build step writes.
import type { Clause, Column } from "./clauses-core.ts";
import type { Dialect, QueryDefinition } from "./definition.ts";
import { CLAUSE, isClause, MODULE } from "./query-internals.ts";
import type { QueryError } from "./query-error.ts";
import { resolveClickhouse } from "./resolve-clickhouse.ts";
import { resolveMysql } from "./resolve-mysql.ts";
import { resolvePostgres } from "./resolve-postgres.ts";
import { resolveSqlite } from "./resolve-sqlite.ts";
import { resolveSqlserver } from "./resolve-sqlserver.ts";
import type { StandardTypedV1 } from "./standard.ts";
import { standardQuery, type StandardQueryV1 } from "./standard-query.ts";
import type { StandardWatchV1 } from "./standard-watch.ts";
import { columnNames, oneValue, paramNames, type Statement } from "./statement.ts";
import { withKinds } from "./values.ts";

/** How many rows a statement returns: `none` is a data-modifying statement without RETURNING. */
export type Cardinality = "many" | "one" | "maybeOne" | "none";

export type Materialize<Row, C extends Cardinality> = C extends "many" ? Row[] : C extends "one" ? Row : C extends "none" ? void : Row | null;

/**
 * Any JSON value: what a `json` or `jsonb` value is when nothing in the schema or the statement
 * gives its shape, and what any value inside JSON a statement builds is where Reylo cannot type it.
 * A key's value may be `undefined`, which a read of a missing key gives and `JSON.stringify` leaves
 * out of a parameter.
 */
export type Json = string | number | boolean | null | { [key: string]: Json | undefined } | Json[];

/** A Postgres array column or parameter under `allow_nested_arrays: true`: an array of `T` at any depth, since Postgres doesn't enforce an array's dimensions. */
export type NestedArray<T> = (T | NestedArray<T>)[];

/**
 * What a JSON parameter with no schema takes: any value `JSON.stringify` writes as JSON, as Reylo
 * sends it. That is `Json`, and at any depth a value with a `toJSON()`, such as a `Date` or a
 * Temporal value, which writes itself as its text.
 */
export type JsonInput = string | number | boolean | null | { toJSON(key: string): unknown } | { readonly [key: string]: JsonInput | undefined } | readonly JsonInput[];

/** A query's types, which its values alone don't show: what an adapter infers the result of `run()` and the error of `try()` from. */
export type ReyloTypes<Params, Row, C extends Cardinality, E = unknown> = {
  readonly element: Row;
  readonly cardinality: C;
  readonly input: Params;
  readonly error: E;
};

/**
 * What an adapter's `try()` resolves to: the value, or the error the database raised. The other field is undefined,
 * so either can be read first, as `if (result.error)`; the shape is Standard Schema's result, with one
 * error where it has a list of issues.
 */
export type TryResult<Value, E> = { readonly value: Value; readonly error?: undefined } | { readonly error: E; readonly value?: undefined };

/** What the query's Standard types say of its result, from which no `Row` is inferred: `~reylo` alone says it, where a list's type would give an index signature's values for the row. */
type Result<Row, C extends Cardinality> = Materialize<Given<Row>, C>;

/**
 * A query: its statement, its parameters and result types (`Params`, `Row`), and the error its
 * database may raise (`E`). Its members are plain names, so none is a column's: an imported query,
 * and one `defineQuery` returns, also has each column of its rows as `$` and the column's name
 * (`QueryColumns`), for a filter or a sort: `where\`${posts.$title} ilike ${pattern}\``.
 */
export interface Query<Params, Row, C extends Cardinality, D extends Dialect, E = QueryError<D>>
  extends StandardTypedV1<Params, Result<Row, C>>, StandardQueryV1<Params, Result<Row, C>, D> {
  readonly dialect: D;
  // `sql` and `raw` carry no doc comment: each module declares `raw` as its own text, which a
  // hover shows, and `sql` a string, which a query with clauses (`.extend`) writes again. `sql` is the base text: a structured parameter (`::rows`, `::row`, src/rows.ts) in a
  // MySQL insert has its column lists written again for the keys each call carries, and the
  // statement Reylo sends ends with the comment naming its file, which `sql` leaves out.
  readonly sql: string;
  readonly raw: string;
  /** Parameter names in binding order. */
  readonly params: readonly string[];
  /**
   * The `.sql` file the query was built from, relative to the project's root: a name for logs and
   * traces. Reylo's own errors about the query start with it. A query defined by hand has none.
   */
  readonly source: string | undefined;
  readonly cardinality: C;
  /**
   * Whether the engine finds nothing in the statement that could write, so that it can be run again after a lost
   * connection. False for any write, a query that locks rows or may call a volatile function, or
   * a query with a filter or sort from `.extend()` in the final SQL. A count omits sorts.
   */
  readonly readOnly: boolean;
  /** Standard Query's `query`: a driver that supports Standard Query runs the import with the same input and output as an adapter does. A ClickHouse query maps no values, and runs through reylo/adapters/clickhouse alone (src/standard-query.ts). */
  readonly "~standard": StandardQueryV1.Props<Params, Result<Row, C>, D> & { readonly query: { readonly cardinality: C; output(rows: readonly Record<string, unknown>[]): Result<Row, C> } };
  readonly "~reylo": ReyloTypes<Params, Row, C, E>;
  /**
   * The query with clauses, a new query that leaves this one as it is: `posts = posts.extend(where\`${posts.$points} > ${7}\`)`.
   * The statement runs as its file writes it, inside a query that filters, sorts or pages its rows,
   * so the new query has this one's parameters and row; `count(query)` counts them. It takes a query
   * that returns any number of rows, and refuses one that sorts, pages or locks its rows itself. On
   * SQL Server and ClickHouse each value is written with its type: `where\`${posts.$points} > ${7}::int\``.
   *
   * @preview A new release may change it.
   */
  extend(...clauses: C extends "many" ? readonly [Clause<Given<Row>>, ...Clause<Given<Row>>[]] : never): this;
  /** The query with its parameters bound, which an adapter's `batch()` runs: `await db.batch([getUser.bindParams({ id: 1 }), …])`. */
  bindParams(...params: ParamsArg<Params>): BoundQuery<Params, Row, C, D>;
}

/** A query with its parameters bound (`.bindParams()`), which an adapter's `batch()` runs. */
export interface BoundQuery<Params, Row, C extends Cardinality, D extends Dialect> {
  readonly query: Query<Params, Row, C, D>;
  readonly params: Params;
}

/** Each bound query's result, as running it alone resolves to it, in the queries' order. */
export type BatchResults<T extends readonly Batchable<any, any, Cardinality, Dialect>[]> = { -readonly [K in keyof T]: BatchResult<T[K]> };
/** One bound query's result; a union of bound queries gives each one's own. */
type BatchResult<B> = B extends Batchable<any, infer Row, infer C, Dialect> ? Materialize<Row, C> : never;
/** What `batch()` reads of a bound query: its query and its parameters. */
type Batchable<Params, Row, C extends Cardinality, D extends Dialect> = Pick<BoundQuery<Params, Row, C, D>, "query" | "params">;

/**
 * A query's columns, each as `$` and its name, for a filter or a sort: those of a row of named
 * columns, and none of a query that returns no rows, one value per row (an array, a number) or rows
 * whose names aren't known (a row typed with an index signature, or `any`).
 *
 * @preview A new release may change it.
 */
export type QueryColumns<Row> = [Row] extends [never]
  ? {}
  : [Row] extends [readonly unknown[]]
    ? {}
    : [Row] extends [object]
      ? string extends keyof Row
        ? {}
        : { readonly [K in keyof Row & string as `$${K}`]: Column<K, Row[K]> }
      : {};

/** The parameters argument, always an object: required when the statement takes any, optional when it takes none. */
export type ParamsArg<Params> = {} extends Params ? [params?: Given<Params>] : [params: Given<Params>];

/**
 * `T`, from which TypeScript infers nothing, and which reads as `T` once it is known, where
 * `NoInfer<T>` would keep its name in an editor's hover. A query alone says its parameters' types: a
 * call's own values would widen them, so that `["owner"]` passed for `("admin" | "member")[]`.
 */
export type Given<T> = [T][T extends any ? 0 : never];

/** The parameters argument, then a client's options, which an adapter's `watch()` takes: the parameters may be left out, as `{}` or `undefined` before options, when the statement takes none, and the options where the client's can be. */
export type WatchArgs<Params, Options> = {} extends Params
  ? [] extends StandardWatchV1.OptionsArg<Options>
    ? [params?: Given<Params>, options?: Options]
    : [params: Given<Params> | undefined, options: Options]
  : [params: Given<Params>, ...StandardWatchV1.OptionsArg<Options>];

const CARDINALITY = ["none", "one", "maybeOne"] as const;

/**
 * A statement's text as its file has it: a colon and the parameter's name for each placeholder,
 * which is found by its form alone. The emitter keeps the same rule (engine/cli/src/ts_module.rs,
 * `written`), and has a module carry a text this doesn't give back.
 */
const written = ({ sql, params }: Statement): string => {
  let places = 0;
  return sql.replace(/(?:\$|@p_)(\d+)|\?/g, (_, number?: number) => {
    const p = params[number ? number - 1 : places++]!;
    return `:${((typeof p === "number" ? params[p] : p) as readonly [string])[0]}`;
  });
};

/** A query of a statement, as a module a build step writes makes it. `raw` is the file's own text where it isn't `written`'s and a line break, and empty where only the line break is missing. */
export function query<Params, Row, C extends Cardinality, D extends Dialect>(q: Statement<D>, raw?: string): Query<Params, Row, C, D> & QueryColumns<Row> {
  const self: Record<PropertyKey, unknown> = {
    dialect: q.dialect,
    sql: q.sql,
    // Read by few apps, so it is made when it is.
    get raw() {
      return raw || written(q) + (raw ?? "\n");
    },
    params: paramNames(q),
    source: q.source,
    cardinality: q.count === undefined ? "many" : CARDINALITY[q.count],
    readOnly: q.readOnly === 1,
    "~standard": { version: 1, vendor: "reylo", query: standardQuery(q) },
    extend(...clauses: unknown[]) {
      if (!clauses.length || !clauses.every(isClause)) throw new TypeError(`${q.source ? `${q.source}: ` : ""}.extend() takes clauses: where, orderBy, limit and offset from "reylo".`);
      // The clauses assemble the query themselves (src/clauses-core.ts), so a query holds nothing of them.
      return query(clauses[0]![CLAUSE].assemble(q, clauses), self.raw as string);
    },
    bindParams: (params = {}) => ({ query: self, params }),
  };
  // Each column, as `$` and its name, which no property of the query's own can be.
  if (!oneValue(q)) for (const name of columnNames(q)) if (name !== undefined) self[`$${name}`] = Object.freeze({ [Symbol.for("reylo.column")]: name });
  return Object.defineProperty(self, MODULE, { value: q }) as never;
}

const RESOLVE: { readonly [D in Dialect]: (def: QueryDefinition<D>) => Statement<D> } = { postgres: resolvePostgres, mysql: resolveMysql, sqlite: resolveSqlite, clickhouse: resolveClickhouse, sqlserver: resolveSqlserver };

type HandDefinition<C, D extends Dialect> = QueryDefinition<D> & { cardinality?: C };

/**
 * A query defined by hand, from its text, its parameters and its columns' kinds, which names its
 * dialect. An imported `.sql` file needs none.
 */
export function defineQuery<Params, Row, C extends Cardinality, D extends Dialect>(def: HandDefinition<C, D> & { params: readonly never[] }): Query<Params, Row, C, D> & QueryColumns<Row> & { readonly params: readonly [] };
export function defineQuery<Params, Row, C extends Cardinality, D extends Dialect>(def: HandDefinition<C, D>): Query<Params, Row, C, D> & QueryColumns<Row>;
export function defineQuery<Params, Row, C extends Cardinality, D extends Dialect>(def: HandDefinition<C, D>): Query<Params, Row, C, D> & QueryColumns<Row> {
  return query((RESOLVE[def.dialect] as (def: QueryDefinition<D>) => Statement<D>)({ ...def, ...(def.inputs && { inputs: withKinds(def.inputs, def.dialect)! }) }), def.sql);
}
