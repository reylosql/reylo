// What a module a build step writes imports (engine/cli/src/ts_pieces.rs): the maker of its query,
// and the reader of each column and the writer of each parameter its statement has, each its own
// export, so that an app's bundle holds the ones its statements use and no other. Nothing here is
// for an app to call: a query defined by hand uses `defineQuery` from "reylo".
import type { Dialect } from "./definition.ts";
import { query as make, type Cardinality } from "./query.ts";
import type { Statement } from "./statement.ts";

/**
 * The form of what a module or a generated file holds, which each passes with its statement. Raise
 * it, with the emitter's (engine/cli/src/ts_pieces.rs, `FORMAT`), when a release would run a file an
 * earlier one wrote differently: a piece it names and this version lacks reads as none, which gives
 * the driver's own value. tests/module-format.json holds the pieces a form has.
 */
export const FORMAT = 1;

/** The query of a module's statement. */
export function query<Params, Row, C extends Cardinality, D extends Dialect>(format: typeof FORMAT, q: Statement<D>, raw?: string) {
  return format === FORMAT ? make<Params, Row, C, D>(q, raw) : outdated(q);
}

// On every database.
export { castWriter, codedNumbersReader, codedReader, codedWriter, columnNumbersReader, numbersReader, readExactJson, rowsWriter, schemaWriter } from "./pieces.ts";
export type { Instance } from "./codecs.ts";
export { checkAny, checkArray, checkBoolean, checkBytes, checkClock, checkClockCast, checkDate, checkDecimal, checkFloat, checkFormats, checkInstant, checkInteger, checkIntegerCast, checkInterval, checkJson, checkLabel, checkPlain, checkSchema, checkSet, checkText, checkUuid, checkYear } from "./checks.ts";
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
  readWrittenBit as mysqlReadWrittenBit,
  readWrittenBytes as mysqlReadWrittenBytes,
  readWrittenTime as mysqlReadWrittenTime,
  readWrittenTimestamp as mysqlReadWrittenTimestamp,
  setWriter as mysqlSetWriter,
  writeAny as mysqlWriteAny,
  writeDate as mysqlWriteDate,
  writeDateTime as mysqlWriteDateTime,
  writeDecimal as mysqlWriteDecimal,
  writeDocument as mysqlWriteDocument,
  writeInstant as mysqlWriteInstant,
  writeInteger as mysqlWriteInteger,
  writeTime as mysqlWriteTime,
  writeValue as mysqlWriteValue,
  writeVector as mysqlWriteVector,
  writeYear as mysqlWriteYear,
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
  readWrittenBytes as mssqlReadWrittenBytes,
  readWrittenTime as mssqlReadWrittenTime,
  writeDocument as mssqlWriteDocument,
  writeNumber as mssqlWriteNumber,
  writeWhole as mssqlWriteWhole,
} from "./sqlserver-values.ts";

/** A module or a file another version of reylo wrote, which this one would run wrong. */
function outdated(def: { readonly source?: string | undefined } | undefined): never {
  throw new TypeError(`${def?.source ? `${def.source}: ` : ""}This query was written by another version of reylo: run reylo generate:typescript again, or clear your bundler's cache.`);
}
export const definePostgresQuery = outdated, defineMysqlQuery = outdated, defineSqliteQuery = outdated, defineClickhouseQuery = outdated, defineSqlserverQuery = outdated;
