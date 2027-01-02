// A MySQL query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/mysql-values.ts): what `defineQuery` runs.
import { DATE, DATETIME, GEOMETRY, JSON_TYPE, LONGLONG } from "./drivers-mysql.ts";
import type { Inputs, QueryDefinition } from "./definition.ts";
import { bareName, isMysqlBits, isMysqlSet, membersOf } from "./engine-type.ts";
import { bitWriter, readBigInteger, readBytes, readDocument, readFloats, readGeometry, readLabel, readSet, readTimestamp, readTruth, readWrittenBit, readWrittenBytes, readWrittenTime, readWrittenTimestamp, setWriter, writeAny, writeDecimal, writeDocument, writeInteger, writeLabel, writeText, writeTime, writeValue, writeVector } from "./mysql-values.ts";
import { readExactJson, type WrittenRead } from "./pieces.ts";
import { resolved, wrapped } from "./resolve.ts";
import type { Read, Statement, Write } from "./statement.ts";
import type { Kind } from "./values.ts";
import { writeBytes, writeWallClock } from "./writers.ts";

type Module = QueryDefinition<"mysql">;

const READERS: Readonly<Record<Kind, Read>> = { int8: readBigInteger, bool: readTruth, bytes: readBytes, timestamp: readTimestamp, json: readDocument, set: readSet, enum: readLabel, "float[]": readFloats, geometry: readGeometry };
/** What each kind's value inside a document is read by. */
const INSIDE: Readonly<Record<Kind, WrittenRead>> = { bytes: readWrittenBytes, bool: readWrittenBit, timestamp: readWrittenTimestamp, time: readWrittenTime, set: readSet, enum: readLabel };
/** The columns a driver is told the type of, by kind. */
const TYPES: Readonly<Record<Kind, number>> = { date: DATE, timestamp: DATETIME, json: JSON_TYPE, geometry: GEOMETRY, unknown: GEOMETRY };

/** The writer of a value of a parameter's type. */
function writerOf({ type, kind }: Inputs[string]): Write {
  if (type.kind === "json") return writeDocument;
  if (type.kind === "array" && isMysqlSet(type)) return setWriter(type.element.type.kind === "enum" ? type.element.type.values.map((v) => v.value as string) : undefined);
  if (type.kind === "array" && bareName(type) === "vector") return writeVector;
  const bits = membersOf(type).find(isMysqlBits);
  if (bits) return bitWriter((bits.kind === "array" && bits.size?.exact) || 64, kind !== "bytes");
  // A TIME is text to JavaScript, and its type's to MySQL.
  if (type.kind === "duration") return writeTime;
  switch (kind) {
    case "int":
    case "int8":
      // MySQL reads the text 0 as the YEAR 2000, and the number 0 as 0000.
      return bareName(type) === "year" ? writeValue : writeInteger;
    case "date":
    case "timestamp":
      return writeWallClock;
    case "bytes":
      return writeBytes;
    case "text":
      // An ENUM that lists '', or whose labels are not known, is text to JavaScript.
      return bareName(type) === "enum" ? writeLabel : writeText;
    case "enum":
      return writeLabel;
    case "unknown":
      return writeAny;
  }
  return type.kind === "decimal" ? writeDecimal : writeValue;
}

/** The statement `q` defines. */
export function resolveMysql(q: Module): Statement<"mysql"> {
  return {
    ...resolved(q, { writerOf, json: writeDocument, untyped: writeAny }),
    read: q.columns?.map(([, kind], i) => wrapped(q, i, READERS[kind] ?? (kind.split("|").includes("timestamp") ? readTimestamp : undefined), readExactJson, (kind) => INSIDE[kind])),
    oids: q.columns?.map(([, kind]) => TYPES[kind] ?? (/\bint8\|/.test(`${kind}|`) && kind !== "int8" ? LONGLONG : undefined)),
    sqlMode: q.sqlMode,
  };
}
