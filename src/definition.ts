// A query's definition as it is written by hand (`defineQuery`): its text, its columns' kinds and its
// parameters' types, which src/resolve-*.ts resolves to the statement the run time runs.
import type { Libraries, Plan } from "./codecs.ts";
import type { SqlMode } from "./engine-core.ts";
import type { EngineType, JsonSchema } from "./engine-type.ts";
import type { Cardinality } from "./query.ts";
import type { RowBuilder } from "./row.ts";
import type { Members, Structured } from "./rows.ts";
import type { Columns, JsonNumbers, Kind } from "./values.ts";

export type Dialect = "postgres" | "mysql" | "sqlite" | "clickhouse" | "sqlserver";

/** A driver's client: each driver's own members, which its half of the run time reads. */
export type AnyClient = Record<string, any> & ((...args: any[]) => any);

/**
 * An AbortSignal, as Reylo reads one: typed here rather than by the DOM's or Node's lib, which a
 * project that type-checks Reylo's sources may leave out. Every runtime Reylo runs on has the class.
 */
export type AbortSignal = {
  readonly aborted: boolean;
  readonly reason: any;
  addEventListener(type: "abort", listener: () => void, options?: { once?: boolean }): void;
  removeEventListener(type: "abort", listener: () => void): void;
};

/** Placeholders' places in a statement: `[start, end]` for each, at JavaScript's offsets, in text order. */
export type Marks = readonly (readonly [number, number])[];

/**
 * Each parameter by name, by whose type its value is written: a parameter with none is bound as it
 * is. A typed JSON parameter carries its schema beside it, and one cast with `::` on MySQL or
 * SQLite the type as written (src/checks.ts, `castCheckFor`). `nullable` is false where the statement
 * takes no null for the parameter, which is then refused, given or left out, except that a JSON
 * parameter's null there is JSON's null.
 *
 * @internal What the engine passes the run time, which any release may change.
 */
export type Inputs = Readonly<Record<string, { readonly type: EngineType; readonly kind?: Kind; readonly schema?: JsonSchema; readonly cast?: string; readonly bindLength?: number; readonly members?: Members; readonly delimiter?: string; readonly nullable?: boolean; readonly codec?: Plan }>>;

/**
 * What `defineQuery` takes.
 *
 * @internal Its fields past `dialect`, `sql`, `params` and `cardinality` are what the engine passes the run time, which any release may change: write a query in a `.sql` file.
 */
export type QueryDefinition<D extends Dialect = Dialect> = {
  dialect: D;
  /** The statement as written: the query's `raw`, and with no `text` its `sql` too, in the database's own placeholders (`$1` on Postgres, `?` on MySQL and SQLite). */
  sql: string;
  /** Its parameters, one name per value the statement binds, in order. */
  params: readonly string[];
  /** The statement as the engine compiled it for the database, the query's `sql`, and its binding order. */
  text?: string;
  order?: readonly string[];
  /** Each placeholder's place in `text` (else `sql`), `[start, end]` at JavaScript's offsets, in text order, for a driver that takes the statement in pieces or its values in the text. */
  marks?: Marks;
  /** How the MySQL session the statement was built on reads strings, where another `sql_mode` would read it otherwise: Reylo writes values into the text only on a session that reads it the same way. */
  sqlMode?: SqlMode;
  inputs?: Inputs;
  /** Each output column's name and kind (src/values.ts), in order. Without them the values are read by the types the result names. */
  columns?: Columns;
  /** Where each JSON column, by position beside `columns`, holds a value that is read as another than its JSON, as a 64-bit integer, a decimal, a date and binary data are, or on Postgres an array written from a Postgres array, `null` for one that holds none (src/values.ts, `numbersInJson`). */
  nonFinite?: readonly (JsonNumbers | null)[];
  /** Each row from its values (src/row.ts); without it, an object of the columns' names built in a loop. */
  row?: RowBuilder;
  /** Output columns, by name, no two rows of the result agree on all of: the Standard Query's `key` (src/standard-query.ts). */
  key?: readonly string[];
  /** Whether the statement's ORDER BY orders its rows totally: the Standard Query's `ordered`. */
  ordered?: boolean;
  /** What about the statement a query around it would undo or could not take (an ORDER BY or a LIMIT at its end, a locking clause, a WITH that writes), which clauses refuse (src/clauses-core.ts). */
  outer?: { readonly order?: true; readonly picks?: true; readonly limit?: true; readonly lock?: true; readonly writes?: true; readonly end?: number; readonly with?: number };
  /** The columns that hold a family `js.codecs` gives another type, by name, each with where in its value the codecs stand (src/codecs.ts). */
  codecs?: Readonly<Record<string, Plan>>;
  /** The classes the codecs build values with (`decimal`, the class of `js.codecs.decimal`'s library). */
  libraries?: Libraries;
  /** Each structured parameter in a MySQL insert, with the lists of `text` written again for the keys a call carries (a Postgres or SQLite insert copies its defaults instead). */
  structured?: readonly Structured[];
  /** The query's `source`: a name for its errors, its trace and the comment on its statement. */
  source?: string;
  /** Whether a Postgres array column may hold nested arrays, as under `allow_nested_arrays: true`: none is refused. */
  nestedArrays?: boolean;
  /** Whether the statement sent carries a comment naming `source` (src/sqlcommenter.ts), which the query's `sql` leaves out. */
  sqlcommenter?: boolean;
  cardinality?: Cardinality;
  /** Whether the result is the one column's values rather than rows that hold them. */
  value?: boolean;
  /** Whether the statement writes nothing, taken at its author's word: the query's `readOnly`. */
  readOnly?: boolean;
};

/** Where the client `effect` from `reylo/effect` makes for a SQLite or Postgres statement keeps the Effect SQL client it reads through (src/effect.ts). */
export const EFFECT_SQL: unique symbol = Symbol.for("reylo.effectSql");

/**
 * A statement's run on an Effect SQL client (src/effect.ts), each rejecting with the `SqlError`
 * Effect's client raised. On SQLite, `driver` is the client's own name for its driver
 * (`sqlite-node`, `d1`, …), `exact` whether it reads every INTEGER as a BigInt, and `raw` the
 * statement's result as the driver returned it. On Postgres, `text` runs the statement with
 * every column in the text format, each value the server's text, and `key` is the client, under
 * which Reylo keeps what it learned of the database's own types.
 */
export type EffectSql = {
  readonly [EFFECT_SQL]:
    | {
        readonly dialect: "sqlite";
        readonly driver: string;
        readonly exact: boolean;
        raw(text: string, values: unknown[]): Promise<unknown>;
      }
    | {
        readonly dialect: "postgres";
        readonly key: object;
        text(text: string, values: (string | null)[]): Promise<{ readonly fields: readonly { readonly name: string; readonly dataTypeId: number }[]; readonly values: readonly (readonly (string | null)[])[] }>;
      };
};
