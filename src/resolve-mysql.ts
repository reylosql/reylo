// A MySQL query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/mysql-values.ts): what `defineQuery` runs.
import { DATE, DATETIME, GEOMETRY, JSON_TYPE, LONGLONG } from "./drivers-mysql.ts";
import type { Inputs, QueryModule } from "./execute.ts";
import { bareName, isMysqlBits, isMysqlSet, membersOf } from "./engine-type.ts";
import { bitWriter, readBigInteger, readDocument, readFloats, readGeometry, readLabel, readSet, readTimestamp, readTruth, setWriter, writeAny, writeDocument, writeInteger, writeValue, writeVector } from "./mysql-values.ts";
import { resolved } from "./resolve.ts";
import type { Read, Statement, Write } from "./statement.ts";
import { exactJson, holdsDecimal, numbersInJson, type Kind } from "./values.ts";
import { writeBytes, writeWallClock } from "./writers.ts";

type Module = QueryModule<"mysql">;

const READERS: Readonly<Record<Kind, Read>> = { int8: readBigInteger, bool: readTruth, timestamp: readTimestamp, json: readDocument, set: readSet, enum: readLabel, "float[]": readFloats, geometry: readGeometry };
/** The columns a driver is told the type of, by kind. */
const TYPES: Readonly<Record<Kind, number>> = { date: DATE, timestamp: DATETIME, json: JSON_TYPE, geometry: GEOMETRY, unknown: GEOMETRY };

/** A column's reader; none where every driver gives its value. */
function readerOf(q: Module, i: number): Read | undefined {
  const [name, kind] = q.columns![i]!;
  let read = READERS[kind];
  const plan = q.nonFinite?.[i];
  if (plan) {
    const parse: Read = kind === "json" && holdsDecimal(plan) ? (v, column, parsed) => (typeof v === "string" && !parsed ? exactJson(v) : v) : (read ?? ((v) => v));
    read = (v, column, parsed) => numbersInJson(parse(v, column, parsed), plan, column, (codec, text) => q.codecRuntime!.decodePlan(codec as never, text, column, q.libraries));
  }
  const codec = q.codecs?.[name];
  if (codec === undefined) return read;
  const inner = read;
  return (v, column, parsed) => q.codecRuntime!.decodePlan(codec, inner ? inner(v, column, parsed) : v, column, q.libraries);
}

/** The writer of a value of a parameter's type. */
function writerOf({ type, kind }: Inputs[string]): Write {
  if (type.kind === "json") return writeDocument;
  if (type.kind === "array" && isMysqlSet(type)) return setWriter(type.element.type.kind === "enum" ? type.element.type.values.map((v) => v.value as string) : undefined);
  if (type.kind === "array" && bareName(type) === "vector") return writeVector;
  switch (kind) {
    case "int":
    case "int8":
      // MySQL reads the text 0 as the YEAR 2000, and the number 0 as 0000.
      return bareName(type) === "year" ? writeValue : writeInteger;
    case "date":
    case "timestamp":
      return writeWallClock;
    case "bytes": {
      const bits = membersOf(type).find(isMysqlBits);
      return bits ? bitWriter((bits.kind === "array" && bits.size?.exact) || 64) : writeBytes;
    }
    case "unknown":
      return writeAny;
  }
  return writeValue;
}

/** The statement `q` defines, run on `drivers`. */
export function resolveMysql(q: Module, drivers: Statement<"mysql">["drivers"]): Statement<"mysql"> {
  return {
    ...resolved(q, drivers, { writerOf, json: writeDocument, untyped: writeAny }),
    read: q.columns?.map((_, i) => readerOf(q, i)),
    oids: q.columns?.map(([, kind]) => TYPES[kind] ?? (/\bint8\|/.test(`${kind}|`) && kind !== "int8" ? LONGLONG : undefined)),
    sqlMode: q.sqlMode,
  };
}
