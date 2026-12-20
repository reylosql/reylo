// The public root entry of `reylo`: re-exports queries, clauses, streaming, migrations, error maps
// and `analyze()`. Generated and bundled modules import `reylo/module` (src/module.ts → src/query.ts),
// and lightweight clause callers can import `reylo/clauses` (src/clauses.ts) without loading the rest.
import { buildTime, type AnalyzeInput, type StatementDescriptor } from "./build-time.ts";

export { count, limit, offset, orderBy, sql, where } from "./clauses.ts";
export type { Clause, Column, Fragment } from "./clauses.ts";

export {
  batch,
  defineClickhouseQuery,
  defineMysqlQuery,
  definePostgresQuery,
  defineQuery,
  defineSqliteQuery,
  defineSqlserverQuery,
} from "./query.ts";
export type {
  BatchResults,
  BoundClient,
  BoundQuery,
  BoundWatch,
  Cardinality,
  Json,
  JsonInput,
  Materialize,
  NestedArray,
  ParamsArg,
  Query,
  QueryColumns,
  QueryDefinition,
  ReyloTypes,
  RunArgs,
  TryResult,
  WatchArgs,
} from "./query.ts";

export type { BatchClient, ClickhouseClient, ClientFor, Dialect, Inputs, MysqlClient, PostgresClient, RunOptions, SqliteClient, SqlserverClient, SyncClientFor } from "./execute.ts";
export { SavepointError } from "./execute.ts";
export type { QueryTrace } from "./trace.ts";
export type { StandardQueryV1 } from "./standard-query.ts";
export type { StandardWatchV1 } from "./standard-watch.ts";
export { stream } from "./stream.ts";
export { checks } from "./checks.ts";
export { codecRuntime, type CodecRuntime } from "./codecs.ts";
export { postgresTypes } from "./postgres-types.ts";
export type { PostgresTypes } from "./values.ts";
export { migrate, type MigrationStorage, type MigrationConnection } from "./migrate.ts";
export type { MigrateOptions } from "./build-time.ts";
export type { AnalyzeInput } from "./build-time.ts";
export type * as TypeDefs from "../spec/index.ts";
export type { ClickhouseCode, ClickhouseErrorFields, ClickhouseQueryError, MysqlCode, MysqlErrorFields, MysqlNarrowing, MysqlQueryError, PostgresCode, PostgresCondition, PostgresErrorFields, PostgresNarrowing, PostgresQueryError, QueryError, SqliteCode, SqliteErrorFields, SqliteNarrowing, SqliteQueryError, SqlserverErrorFields, SqlserverQueryError } from "./query-error.ts";
export type { MysqlErrno } from "./error-codes-mysql.ts";
export { clickhouseErrors, mysqlErrors, postgresErrors } from "./errors.ts";

/**
 * One statement's types as plain data that serializes to JSON, in Reylo Type Defs: its parameters and
 * columns with their types and nullability, its cardinality, its kind, and `sql` with the database's
 * own placeholders. It is what `reylo analyze` prints, for a tool that reads a statement's types
 * rather than running it.
 *
 * It reads the database the type check reads (`direct_url` in the project file, else `DATABASE_URL`),
 * unless `url` names another, and the project file's `allow_untyped_params`. A statement the database or the
 * engine refuses comes back with its diagnostics, each at its place, and no columns. It rejects only
 * where it cannot analyze at all: no database named, a project file it cannot read, no engine to run,
 * or a database it cannot reach. Calls with the same URL share one connection, which closes a moment
 * after the last. Each reads the catalog as it stands when it is made, so a migration run between two
 * calls shows in the second.
 *
 * It runs on Node and Bun, at build time or in a script, and the bundle of an app that does not call
 * it holds none of it.
 *
 * @preview Reylo Type Defs is an internal draft exposed for tooling, and
 * descriptor fields may change between releases. Each descriptor names its schema URL in `$schema`.
 */
export async function analyze(input: AnalyzeInput): Promise<StatementDescriptor> {
  return buildTime().analyze(input);
}
