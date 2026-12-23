// What a module a build step writes imports (engine/cli/src/ts_pieces.rs): the maker of its query,
// and the reader of each column and the writer of each parameter its statement has, each its own
// export, so that an app's bundle holds the ones its statements use and no other. Nothing here is
// for an app to call: a query defined by hand uses `defineQuery` from "reylo".
export { query } from "./query.ts";

// On every database.
export { castWriter, codedNumbersReader, codedReader, codedWriter, numbersReader, readExactJson, rowsWriter, schemaWriter } from "./pieces.ts";
export { checkAny, checkArray, checkBoolean, checkBytes, checkClockCast, checkDate, checkDecimal, checkFloat, checkFormats, checkInstant, checkInteger, checkIntegerCast, checkInterval, checkJson, checkLabel, checkPlain, checkSchema, checkText, checkUuid } from "./checks.ts";
export { formats as schemaFormats } from "./json-formats.ts";
export { describes } from "./json-schema.ts";
export { writeBytes, writeInstant, writeNever, writeWallClock } from "./writers.ts";
export { codecRuntime } from "./codecs.ts";

// Postgres.
export { readBool, readBytes, readDate, readInt8, readInterval, readJson, readNumber, readTimestamp, readTimestamptz, readVector } from "./values.ts";
export { arrayReader, arrayWriter, numericWriter, writeDate, writeFloat, writeInterval, writeJsonText, writeTimestamptz } from "./postgres-values.ts";
export { kindReader, literalWriter, liveRows, moneyCheck, vectorWriter, wholeArrayWriter, writeHstore, writeMoney } from "./postgres-rare.ts";

// MySQL.
export {
  bitWriter as mysqlBitWriter,
  readBigInteger as mysqlReadBigInteger,
  readBytes as mysqlReadBytes,
  readDocument as mysqlReadDocument,
  readFloats as mysqlReadFloats,
  readGeometry as mysqlReadGeometry,
  readLabel as mysqlReadLabel,
  readSet as mysqlReadSet,
  readTimestamp as mysqlReadTimestamp,
  readTruth as mysqlReadTruth,
  setWriter as mysqlSetWriter,
  writeAny as mysqlWriteAny,
  writeDocument as mysqlWriteDocument,
  writeInteger as mysqlWriteInteger,
  writeValue as mysqlWriteValue,
  writeVector as mysqlWriteVector,
} from "./mysql-values.ts";

// SQLite.
export {
  classReader as sqliteClassReader,
  readBigInteger as sqliteReadBigInteger,
  readDocument as sqliteReadDocument,
  readInteger as sqliteReadInteger,
  readText as sqliteReadText,
  readTruth as sqliteReadTruth,
  writeBigInteger as sqliteWriteBigInteger,
  writeDocument as sqliteWriteDocument,
  writeInteger as sqliteWriteInteger,
  writeValue as sqliteWriteValue,
} from "./sqlite-values.ts";

// SQL Server.
export {
  readBigInteger as mssqlReadBigInteger,
  readDecimal as mssqlReadDecimal,
  readDocument as mssqlReadDocument,
  writeDocument as mssqlWriteDocument,
  writeNumber as mssqlWriteNumber,
  writeWhole as mssqlWriteWhole,
} from "./sqlserver-values.ts";

import type { Dialect } from "./definition.ts";

/** What a module or a file an earlier reylo wrote calls to make its query: this version runs neither. */
const outdated = (_: Dialect) => (def: { readonly source?: string }): never => {
  throw new TypeError(`${def?.source ? `${def.source}: ` : ""}This query was written by an earlier version of reylo: run reylo generate:typescript again, or clear your bundler's cache.`);
};
export const definePostgresQuery = /* @__PURE__ */ outdated("postgres"), defineMysqlQuery = /* @__PURE__ */ outdated("mysql"), defineSqliteQuery = /* @__PURE__ */ outdated("sqlite"), defineClickhouseQuery = /* @__PURE__ */ outdated("clickhouse"), defineSqlserverQuery = /* @__PURE__ */ outdated("sqlserver");
