// What a module a build step writes imports: the maker of its query, and the pieces of the run time
// its statement uses, each its own export, so that an app's bundle holds the ones its statements
// use and no other. Nothing here is for an app to call.
import type { Dialect, QueryDefinition } from "./definition.ts";
import { defineQuery } from "./query.ts";

const define = <D extends Dialect>(dialect: D) => (def: any) => defineQuery({ ...(def as QueryDefinition<D>), dialect });
export const definePostgresQuery = define("postgres"), defineMysqlQuery = define("mysql"), defineSqliteQuery = define("sqlite"), defineClickhouseQuery = define("clickhouse"), defineSqlserverQuery = define("sqlserver");
export { checks } from "./checks.ts";
export { codecRuntime } from "./codecs.ts";
const none = undefined;
export { none as postgresTypes, none as jsonNumbers, none as jsonWriter, none as arrayDimensions, none as readBool, none as readNumber, none as readInt8, none as readDate, none as readTimestamp, none as readTimestamptz, none as readInterval, none as readJson, none as readBytes, none as readVector, none as readSet, none as knexDriver, none as timeCheck, none as binaryCheck, none as nonFiniteCheck, none as effectDriver, none as slonikDriver, none as drizzlePostgresDriver, none as pgPromiseDriver, none as pgliteDriver, none as pgDriver, none as neonDriver, none as postgresJsDriver, none as bunPostgresDriver, none as bunMysqlDriver, none as mariadbDriver, none as mysql2Driver, none as planetscaleDriver, none as effectSqliteDriver, none as durableObjectDriver, none as sqliteWasmDriver, none as sqlJsDriver, none as syncSqliteDriver, none as bunSqliteDriver, none as libsqlDriver, none as tursoDriver, none as sqlitePackageDriver, none as sqlite3Driver, none as d1Driver };
