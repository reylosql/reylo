// MySQL's readers of a column's value and writers of a parameter's, each its own export, so that a
// module imports the ones its statement uses (src/module.ts). A driver reads by the result's own
// types what they alone tell (a BIGINT of an expression the bound value decides, a time's fraction
// digits, src/drivers-mysql.ts); a reader takes each driver's form of the value, and the raw one a
// Standard Query's driver hands over.
import type { Read, Write } from "./statement.ts";
import { bigInteger, bitsInteger, bytesOf, DecodeError, float32s, truth, vectorText, writeJson } from "./values.ts";
import { refuse, writeBytes, writeWallClock } from "./writers.ts";

/** A BIGINT as a BigInt, from its digits or the driver's own. */
export const readBigInteger: Read = bigInteger;

/** A `tinyint(1)` or a `bit(1)`, stored as 0 or 1. */
export const readTruth: Read = truth;

/** A DATETIME or a TIMESTAMP, whose date and time a `T` parts. */
export const readTimestamp: Read = (v) => (typeof v === "string" ? v.replace(" ", "T") : v);

/** A JSON document from its text. `parsed` says the driver read it itself (Bun.sql). */
export const readDocument: Read = (v, _, parsed) => (typeof v === "string" && !parsed ? JSON.parse(v) : v);

/** Binary data. Bun.sql reads a BIT(1) as a truth value, whatever type the statement gives it. */
export const readBytes: Read = (v) => (typeof v === "boolean" ? Uint8Array.of(+v) : v);

/** The bytes a document holds as MySQL writes them there, by their protocol type and in base64, `base64:type15:AQI=`. Text of no such form is an argument of another type that `coalesce` picked, whose bytes a column gives. */
export const readWrittenBytes: Read = (v) => {
  const type = /^base64:type\d+:/.exec(v);
  return type ? bytesOf(v.slice(type[0].length), "base64") : bytesOf(v, "utf8");
};

/** A truth value a document holds: a BIT(1) in the same form, or a TINYINT(1) or a comparison written as its number, one other than 1 and 0 refused as a column's is. */
export const readWrittenBit: Read = (v, name) => truth(typeof v === "string" ? (readWrittenBytes(v, name) as Uint8Array)[0] : v, name);

/** A DATETIME or a TIMESTAMP a document holds, which has six digits of a fraction there: the `digits` its type has, and a `T` between its date and time. */
export const readWrittenTimestamp = (v: string, _?: string, digits = 0): string => (v.length === 26 ? `${v.slice(0, 10)}T${v.slice(11, digits === 0 ? 19 : 20 + digits)}` : v);

/** A TIME a document holds, in the same way. */
export const readWrittenTime = (v: string, _?: string, digits = 0): string => (v.charCodeAt(v.length - 7) === 46 ? v.slice(0, v.length - (digits === 0 ? 7 : 6 - digits)) : v);

/** A SET as a Set of its members. */
export const readSet: Read = (v) => (typeof v === "string" ? new Set(v === "" ? [] : v.split(",")) : Array.isArray(v) ? new Set(v) : v);

/** An ENUM's label. MySQL stores `''` for a value the ENUM does not list, under INSERT IGNORE or outside strict mode, which the column's union does not admit. */
export const readLabel: Read = (v, name) => {
  if (v === "") throw new DecodeError(`Column "${name}" holds "", which is none of its ENUM's labels: MySQL stores it for a value the column does not list, under INSERT IGNORE or outside strict mode. Select nullif(${name}, '') to read such a row.`);
  return v;
};

/** A VECTOR's floats, from its bytes or the driver's own numbers. */
export const readFloats: Read = (v, name) => (v instanceof Uint8Array ? float32s(v, name) : Array.isArray(v) ? v : Array.from(v));

/** A GEOMETRY's bytes. A driver that parses one into an object keeps no way back to them. */
export const readGeometry: Read = (v, name) => {
  if (v instanceof Uint8Array) return v;
  throw new DecodeError(`Column "${name}" holds a GEOMETRY its driver parsed: its raw value is its bytes, which a driver gives with its conversions off (mysql2's typeCast returning field.buffer()).`);
};

/** A number, a decimal's or a double's, and any other value as it is: MySQL holds no NaN and no infinity. */
export const writeValue: Write = (v, name) => (typeof v === "number" && !Number.isFinite(v) ? refuse(name, `is ${v}, which MySQL holds no value for.`) : v);

/** A DECIMAL's text and a TIME's, each at a place a driver that writes values into the statement asks for, since MySQL reads neither in quotes as its type. */
export const writeDecimal: Write = (v, name, bound) => ((bound.decimals ??= []).push(bound.values.length), writeValue(v, name, bound));
export const writeTime: Write = (v, name, bound) => {
  if (typeof v === "string") {
    const m = /^\s*[-+]?(\d+)(?::(\d+)(?::(\d+))?)?/.exec(v);
    if (!m || (m[2] !== undefined && Number(m[1]) > 838) || Number(m[2]) > 59 || Number(m[3]) > 59) refuse(name, `is a TIME, from -838:59:59 to 838:59:59; got ${JSON.stringify(v)}, which MySQL reads as NULL or as another time.`);
  }
  (bound.times ??= []).push(bound.values.length);
  return writeValue(v, name, bound);
};

/**
 * A date with or without its time, as text MySQL has one for. It reads any other as NULL in a cast or a function
 * and as text in a comparison, with no error, so that `cast(:until as date) is null` turns a filter off. Its zero
 * dates have a month or a day of 0.
 */
export const writeClock: Write = (v, name, bound) => {
  if (typeof v === "string") {
    const [year, month, day, hour, minute, second] = (/^\s*(\d{4,})-(\d+)-(\d+)(?:[T\s]+(\d+):(\d+)(?::(\d+))?)?/.exec(v) ?? []).slice(1).map(Number) as [number, number, number, number, number, number];
    const leap = year % 4 === 0 && (year % 100 !== 0 || (year % 400 === 0 && year !== 0));
    const days = month === 2 ? (leap ? 29 : 28) : [4, 6, 9, 11].includes(month) ? 30 : 31;
    if (!/^\s*\d/.test(v) || year > 9999 || month > 12 || day > days || hour > 23 || minute > 59 || second > 59) refuse(name, `is a date, and MySQL has none that is ${JSON.stringify(v)}, which it reads as NULL.`);
  }
  return writeWallClock(v, name, bound);
};

/** A value stored in a YEAR, which holds 0 and 1901 to 2155: MySQL stores 26 as 2026. */
export const writeYear: Write = (v, name, bound) => {
  const year = Number(v);
  return year !== 0 && !(year >= 1901 && year <= 2155) ? refuse(name, `is a YEAR, 0 or 1901 to 2155; got ${JSON.stringify(v)}.`) : writeValue(v, name, bound);
};

/**
 * A whole number of an integer parameter, as a BigInt: mysql2 binds a number as a DOUBLE, which
 * MySQL refuses for a LIMIT, and once a statement has run with one in an integer's place reads
 * later digits through it, rounding a BIGINT past 2^53. So is a string of digits, which an adapter that
 * writes values into the statement would quote: a LIMIT refuses one, and arithmetic reads it as a
 * DOUBLE. A fraction stays the DOUBLE it is.
 */
export const writeInteger: Write = (v, name, bound) => (/^-?\d+$/.test(v as string) ? BigInt(v as string) : writeValue(v, name, bound));

/** A JSON value as its text. One the statement takes no NULL for is given null here, which is JSON's null. */
export const writeDocument: Write = (v, name) => (v === undefined ? refuse(name, "is missing, and the statement takes no null for it.") : (writeJson(v, "mysql", (why) => refuse(name, why)) ?? null));

/** A SET as its members joined by commas, in the order its column declares them: MySQL compares one with a parameter's text as it is written. */
export const setWriter = (labels: readonly string[] = []): Write => (v, name, bound) =>
  Array.isArray(v) ? refuse(name, "is a SET, which takes a Set of its members, as `.run()` returns one; got an array. Pass new Set(array).") : v instanceof Set ? [...v].sort((a, b) => labels.indexOf(a) - labels.indexOf(b)).join(",") : writeValue(v, name, bound);

/** A VECTOR as the text of its floats, `[1,2.5]`, which `to_vector(?)` reads. */
export const writeVector: Write = (v, name) =>
  Array.isArray(v)
    ? (v.forEach((e, i) => typeof e === "number" && Number.isFinite(e) || refuse(name, `is a VECTOR, an array of finite numbers, and the element at [${i}] is ${typeof e === "string" ? JSON.stringify(e) : typeof e === "number" ? e : typeof e}.`)), vectorText(v))
    : v;

/** A BIT's bytes as the integer their bits make, which MySQL reads alike in a comparison and a write. One of 2^53 or more is a BigInt, whose place a driver that binds one as its digits asks for (mysql2). `mixed` says the parameter takes values of another type too, as one compared with a BIT(1) does. */
export const bitWriter = (width = 64, mixed = false): Write => (v, name, bound) => {
  if (mixed && !(v instanceof Uint8Array)) return writeValue(v, name, bound);
  const n = bitsInteger(writeBytes(v, name, bound) as Uint8Array, width) ?? refuse(name, `is a BIT(${width}), and its bytes hold more than ${width} bits.`);
  if (typeof n === "bigint") (bound.wide ??= []).push(bound.values.length);
  return n;
};

/** A value of a parameter with no type: a document as its JSON text, which each driver writes its own way (as a list of values, or as `key` = value pairs). A stream is the driver's to send. */
export const writeAny: Write = (v, name, bound) => (typeof v === "object" && !(v instanceof Uint8Array || v instanceof Date || typeof (v as { pipe?: unknown }).pipe === "function") ? JSON.stringify(v) : writeValue(v, name, bound));
