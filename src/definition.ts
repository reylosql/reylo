// A query's definition as it is written by hand (`defineQuery`): its text, its columns' kinds and its
// parameters' types, which src/resolve-*.ts resolves to the statement the run time runs.
import type { Checks } from "./checks.ts";
import type { CodecRuntime, Libraries, Plan } from "./codecs.ts";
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
 * Each parameter by name: `type` is the engine's type for it. The run time reads it where a
 * driver binds a value of one type wrong (an array to a SQL array on postgres.js and Bun.sql, to
 * JSON on pg); a query without it, defined by hand or built before 2026-10-12, binds every value
 * as it is. A typed JSON parameter (wiki/typed-json-params.md) carries its schema beside it, and
 * a parameter cast with `::` on MySQL or SQLite the type as written (src/rows.ts, `checkCast`).
 * `nullable` is false where the statement takes no null for the parameter, which the run time
 * then refuses, given or left out, except that a JSON parameter's null there is JSON's null; a
 * query defined by hand without it binds what it is given.
 */
export type Inputs = Readonly<Record<string, { readonly type: EngineType; readonly kind?: Kind; readonly schema?: JsonSchema; readonly cast?: string; readonly bindLength?: number; readonly members?: Members; readonly delimiter?: string; readonly nullable?: boolean; readonly codec?: Plan }>>;

export type QueryDefinition<D extends Dialect = Dialect> = {
  dialect: D;
  /** The statement as written, Reylo's placeholders in place: the query's `raw`. */
  sql: string;
  params: readonly string[];
  /**
   * The statement as the engine compiled it for the database, the query's `sql`, and its binding
   * order: every build step puts them in the module. A query defined by hand without them is taken
   * as written: `sql` is the statement the database receives, in its own placeholders (`$1` on
   * Postgres, `?` on MySQL and SQLite), and `params` its binding order, one name per value.
   */
  text?: string;
  order?: readonly string[];
  /** Each placeholder's place in `text` (else `sql`), `[start, end]` at JavaScript's offsets, in text order, as the engine found them: a build step writes them for Postgres and MySQL. Slonik, whose tag takes the statement in pieces, and mysql2 on a server that refuses prepared statements, where Reylo writes the values into the text, refuse a query without them. */
  marks?: Marks;
  /** How the MySQL session the statement was built on reads strings, where another `sql_mode` would read it otherwise: a build step writes it, and Reylo writes values into the text only on a session that reads it the same way. */
  sqlMode?: SqlMode;
  /** Each parameter's type, by name, as the engine found it: every build step puts it in the module, and a driver that binds some values wrong gets them converted by it. */
  inputs?: Inputs;
  /** Each output column's name and kind (src/values.ts), in order: every build step puts them in the module, and the run time gives each value its kind by them. */
  columns?: Columns;
  /** Where each JSON column, by position beside `columns`, holds a 64-bit integer, a decimal or, on Postgres, an array written from a Postgres array, `null` for one that holds none: a build step puts it in the module, and the run time refuses such an integer past 2^53 - 1 and such an array deeper than its type, and reads such a decimal as its digits or by its codec (`decimal:<library>`, whose class `libraries` passes) (src/values.ts, `JsonNumbers`). */
  nonFinite?: readonly (JsonNumbers | null)[];
  /** Each row as an object of the columns' names, one shape for every row (src/row.ts): every build step writes it beside `columns`; a query defined by hand without it builds the same object in a loop. */
  row?: RowBuilder;
  /** The result key: output columns, by name, no two rows of the result agree on all of, where the analysis proves one for a result that can hold more than one row. A build step puts it in the module; the query's Standard Query `key` (src/standard-query.ts). */
  key?: readonly string[];
  /** Whether the statement's ORDER BY orders its rows totally, so the order is the same on every run, where the analysis proves it. A build step puts it in the module; the query's Standard Query `ordered` (src/standard-query.ts). */
  ordered?: boolean;
  /** For a query, what about it a query around it would undo or could not take (an ORDER BY or a LIMIT at its end, a locking clause, a WITH that writes), which `.extend()`'s clauses refuse (src/clauses.ts): a build step puts it in the module of every statement the engine read as a query, `{}` for one with none of them. A query defined by hand passes it to take clauses. */
  outer?: { readonly order?: true; readonly limit?: true; readonly lock?: true; readonly writes?: true; readonly end?: number };
  /** The columns that hold a family the project file's `js.codecs` gives another type, by name, each with where in its value the codecs stand (src/codecs.ts): a build step writes them where there are any. */
  codecs?: Readonly<Record<string, Plan>>;
  /** The classes the codecs build values with (`decimal`, the class of `js.codecs.decimal`'s library), which a build step's module imports from the app's install where a codec needs one. */
  libraries?: Libraries;
  /** `js.codecs` at run time, `codecRuntime` from "reylo": a build step passes it where `codecs` or a parameter names a codec, so that an app none of whose statements holds such a value bundles none of it. A query defined with `defineQuery` has it. */
  codecRuntime?: CodecRuntime;
  /** Each structured parameter in a MySQL insert, with the lists of `text` the run time writes again for the keys a call carries (a Postgres or SQLite insert copies its defaults instead). */
  structured?: readonly Structured[];
  /** The `.sql` file, relative to the project's root and written with `/`: the query's `source`. Every build step puts it in the module. */
  source?: string;
  /** Whether a Postgres array column may hold nested arrays, as a build step writes where the project file says `allow_nested_arrays: true`: none is refused. */
  nestedArrays?: boolean;
  /** Whether the statement Reylo sends carries a sqlcommenter comment naming `source` (src/sqlcommenter.ts), as a build step writes unless the project file says `sqlcommenter: false`. The query's `sql` leaves it out. */
  sqlcommenter?: boolean;
  cardinality?: Cardinality;
  /** Whether the result is the one column's values rather than rows that hold them, as a build step writes where the statement gives the column no name: the query's `Row` is that value's type. */
  value?: boolean;
  /** Whether the statement writes nothing: the engine's verdict in a module a build step writes, and the author's own word in a query defined by hand, which the run time trusts as given. The query's `readOnly`. */
  readOnly?: boolean;
  /** The checks of a typed JSON, structured or cast parameter, `checks` from "reylo": a build step passes them where the statement has one, so that an app none of whose statements has one bundles none of them. */
  checks?: Checks;
};

/** Where the client `effect` from `reylo/effect` passes to `.run()` for a SQLite or Postgres statement keeps the Effect SQL client it reads through (src/effect.ts). */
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
