// Standard Query: a SQL statement a driver can execute, as a typed function from an input to an
// output. A query is a Standard Typed (its `~standard.types` are the input and the output), and
// `~standard.query` holds the statement, the database it is written for, and two mappings: from
// the input to the values the driver binds, and from the rows the driver reads raw to the output.
// A driver that supports it runs the statement with `encode`'s values, reads every row as an
// array of raw values with its own conversions off, and returns what `decode` returns.
//
// Every Reylo query is one, with the same input and output as an adapter gives it. What an adapter
// takes from its driver's result, a Standard Query has none of: on MySQL a DATETIME's, a
// TIMESTAMP's and a TIME's fraction digits are as the driver read them. A ClickHouse query alone
// maps no values: it names and types each parameter in the statement and takes its value as a
// setting of the request, and its result is one body in its binary format.
import type { Dialect } from "./definition.ts";
import { textOf } from "./postgres-values.ts";
import type { StandardTypedV1 } from "./standard.ts";
import { columnNames, encode, materialize, oneValue, rowsOf, sent, type Statement } from "./statement.ts";
import { DecodeError } from "./values.ts";

/** The Standard Query interface: a statement a driver can execute, as a typed function from an input to an output. */
export interface StandardQueryV1<Input = unknown, Output = Input, D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect>
  extends StandardTypedV1<Input, Output> {
  /** The Standard properties. */
  readonly "~standard": StandardQueryV1.Props<Input, Output, D>;
}

export declare namespace StandardQueryV1 {
  /** The Standard Query properties interface. */
  export interface Props<Input = unknown, Output = Input, D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect>
    extends StandardTypedV1.Props<Input, Output> {
    /** The statement and its two mappings. */
    readonly query: Query<Output, D>;
  }

  /** The Standard Query query interface. */
  export interface Query<Output = unknown, D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect> {
    /** The database the statement is written for. A driver refuses a query for another one. */
    readonly dialect: D;
    /** The statement, with the database's positional placeholders: `$1`, `$2` on Postgres, `?` on MySQL and SQLite. ClickHouse has none: its statement names and types each parameter, `{id:UInt64}`. */
    readonly text: string;
    /**
     * Maps the input to the values to bind, one per placeholder, in order, each in its database's
     * raw form. The driver passes the input as the caller gave it, `undefined` when it was left
     * out. Throws a `TypeError` for an input it cannot bind, and for any input on ClickHouse,
     * which binds no list of values: a parameter goes by its name, as a setting of the request.
     */
    encode(input: unknown): readonly RawValue<D>[];
    /**
     * Maps the raw result to the output: every row the statement returned, each an array of raw
     * values in the order the statement selects them. Throws for a result that does not fit the
     * output (a second row where at most one is expected, say), and for any result on ClickHouse,
     * whose rows come as one body in its binary format, which `.run()` reads.
     */
    decode(rows: readonly (readonly RawValue<D>[])[]): Output;
    /**
     * How many rows the statement returns: any number, exactly one, at most one, or none. A driver
     * that treats a list of rows otherwise than one value reads it here, since an output that is an
     * array may be one row's value (`select array_agg(id) from t`). Absent where it is not known.
     */
    readonly cardinality?: StandardQueryV1.Cardinality;
    /**
     * The result key: columns of `columns`, by name, that identify each row of the result, since no
     * two rows the statement returns agree on all of them (a null counting as equal to another
     * null). A driver comparing two results of the query tells by it that a row changed in place
     * rather than one row going and another coming. Never empty: absent where the statement returns
     * one row at most, which its cardinality says, and where no key is known.
     */
    readonly key?: readonly string[];
    /**
     * Each output column, in the order the statement selects them: its name, and `decode`, which
     * maps one raw value of the column, never NULL, to the value `decode` puts in the row. With
     * `output`, it lets a driver that reads a result value by value decode each value once, as it
     * reads it, rather than hand `decode` the raw rows. NULL is null in the row, and a driver
     * never calls a column's `decode` for it. Absent where the columns are not known, and on
     * ClickHouse, which has no raw value for a decoder to take.
     */
    readonly columns?: readonly Column<D>[];
    /**
     * Maps rows already decoded through `columns`, each an object keyed by the columns' names, to
     * the output, as `decode` does once it has decoded them: `decode(rows)` equals `output` of the
     * same rows with each value through its column's `decode`. Throws as `decode` does for a result
     * that does not fit the output (a second row where at most one is expected, say). Present
     * wherever `columns` is.
     */
    output?(rows: readonly Record<string, unknown>[]): Output;
    /**
     * Whether the order of the rows is total: the statement's ORDER BY sorts by a key of the rows
     * it sorts, so no two rows of a result tie and the order is the same on every run. A driver
     * comparing two results of the query by position can rely on it. `true` where the order is
     * total, and absent otherwise, a statement of one row at most included; a query's declared
     * type carries the literal `true`, so a driver's signature can require it.
     */
    readonly ordered?: true;
  }

  /** One output column of a query: its name, and the decoder of its raw values. */
  export interface Column<D extends StandardQueryV1.Dialect = StandardQueryV1.Dialect> {
    /** The column's name, as the rows `output` takes are keyed by it, and as the database names it. A driver keys a row by this name, by position, since the name it reads from the database can differ. */
    readonly name: string;
    /** Maps one raw value of the column, never NULL, to its value in the output's rows. */
    decode(value: Exclude<RawValue<D>, null>): unknown;
  }

  /** How many rows a statement returns: any number, exactly one, at most one, or none. */
  export type Cardinality = "many" | "one" | "maybeOne" | "none";

  /** The database a statement is written for. */
  export type Dialect =
    | "postgres"
    | "mysql"
    | "sqlite"
    // Accepts any string: allows other databases while preserving autocomplete
    | ({} & string);

  /**
   * A value in its raw form: what a driver of the database reads before converting anything, and
   * binds without converting anything. On Postgres, the value's text as the server sends it in
   * the text format. NULL is `null`. ClickHouse has no such form, and a query on it maps no values.
   */
  export type RawValue<D extends Dialect = Dialect> =
    | null
    | (D extends "postgres" ? string : D extends "mysql" | "sqlite" ? string | number | bigint | Uint8Array : unknown);

  /** The arguments a driver takes after the query: optional when the input can be empty. */
  export type InferArgs<Q extends StandardTypedV1> = {} extends StandardTypedV1.InferInput<Q>
    ? [input?: StandardTypedV1.InferInput<Q>]
    : [input: StandardTypedV1.InferInput<Q>];
}

/** What a Standard Query takes, and for one of Reylo's own more arguments than any call has. TypeScript names every signature a call's arguments fit the number of, so an error in a call of a Reylo query is then of the one signature that is for it. */
type Others<Q extends StandardTypedV1> = Q extends { readonly bindParams: unknown } ? [never, never, never, never] : StandardQueryV1.InferArgs<Q>;
/** What runs a Standard Query of any tool's: Reylo's own drivers (src/postgres.ts). `Now` is of a database that answers at once. */
export interface RunsStandard<D extends Dialect, Now = false> {
  /** Runs a Standard Query, which another tool may have made, and gives back its output. */
  run<Q extends StandardQueryV1<any, any, D>>(query: Q, ...input: Others<Q>): Now extends true ? StandardTypedV1.InferOutput<Q> : Promise<StandardTypedV1.InferOutput<Q>>;
}

/** The query members of a statement: the encode and the decode its adapters run, with no driver between them. */
export function standardQuery<D extends Dialect>(q: Statement<D>): StandardQueryV1.Query<any, D> {
  const of = q.source ? `${q.source}: ` : "", postgres = q.dialect === "postgres", names = columnNames(q);
  const unmapped = (): never => {
    throw new TypeError(`${of}A Standard Query maps no values on ClickHouse: run it with reylo/adapters/clickhouse.`);
  };
  const mapped = q.dialect !== "clickhouse";
  const text = (v: unknown, name: string) => (!postgres || typeof v === "string" ? v : (() => {
    throw new DecodeError(`Column "${name}" is not in Postgres's text form: a driver hands a Standard Query each value's text.`);
  })());
  return {
    dialect: q.dialect,
    get text() {
      return sent(q);
    },
    encode(input = {}) {
      if (!mapped) unmapped();
      const { text, values } = encode(q, input);
      // A structured insert's text names the keys its input carries, and SQL Server's driver declares each parameter, whose length a result's type may follow, and checks a clause's value by the type beside it, which the text doesn't hold.
      if (text !== q.sql || q.declare?.some((d) => typeof d === "string" || d?.[3])) throw new TypeError(`${of}This statement's text, or how a parameter of it is declared, depends on its input, so an adapter runs it, not a Standard Query.`);
      // A number the input holds goes as one: a driver a Standard Query runs on may bind no BigInt.
      const given = (v: unknown, i: number): unknown => {
        const at = q.params[i]!, [name] = (typeof at === "number" ? q.params[at] : at) as readonly [string];
        return typeof v === "bigint" && typeof (input as Record<string, unknown>)[name] !== "bigint" && Number.isSafeInteger(Number(v)) ? Number(v) : v;
      };
      return (postgres ? values.map(textOf) : values.map(given)) as never;
    },
    decode(rows) {
      if (!mapped) unmapped();
      if (q.count === 0) return undefined;
      if (!q.row) throw new TypeError(`${of}A query defined by hand without its columns maps no rows to its output.`);
      return materialize(q, rowsOf(q, rows.map((row) => {
        if (row.length !== names.length) throw new DecodeError(`The statement selects ${names.length} columns, and a row has ${row.length}.`);
        return row.map((v, i) => (v === null || v === undefined ? null : text(v, names[i]!)));
      })));
    },
    output: (rows) => (mapped ? materialize(q, oneValue(q) ? rows.map((row) => row[names[0]!]) : (rows as unknown[])) : unmapped()),
    cardinality: q.count === undefined ? "many" : (["none", "one", "maybeOne"] as const)[q.count],
    ...(q.key && { key: q.key }),
    ...(q.ordered && { ordered: true as const }),
    ...(mapped && (q.row || q.count === 0) && { columns: Object.freeze(names.map((name, i) => Object.freeze({ name, decode: (v: unknown) => (v === null ? v : (text(v, name), q.read?.[i] ? q.read[i](v, name) : v)) }))) as never }),
  };
}
