// MySQL's readers of a column's value and writers of a parameter's, each its own export, so that a
// module imports the ones its statement uses (src/module.ts). A driver reads by the result's own
// types what they alone tell (a BIGINT of an expression the bound value decides, a time's fraction
// digits, src/drivers-mysql.ts); a reader takes each driver's form of the value, and the raw one a
// Standard Query's driver hands over.
import type { Read, Write } from "./statement.ts";
import { bigInteger, bitsInteger, bytesOf, DecodeError, describe, float32s, truth, vectorText, writeJson } from "./values.ts";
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
  (bound.times ??= []).push(bound.values.length);
  return writeValue(held(v, name, "a TIME", isTime), name, bound);
};

/** Whether text is a date, with a time or none, that MySQL has: its zero dates have a month or a day of 0, and it has no 0000-02-29. */
export const isDate = (s: string): boolean => {
  const m = /^\s*(\d{4,})([-/.])(\d\d?)\2(\d\d?)(?:(?:T|\s+)(\d\d?):(\d\d?)(?::(\d\d?)(?:\.\d*)?(?:Z|(?!-00:00)[-+](?:0\d|1[0-3]):[0-5]\d|\+14:00)?)?|\s*)$/.exec(s) ?? /^\s*(\d{4})()(\d\d)(\d\d)(?:(\d\d)(\d\d)(\d\d)(?:\.\d*)?)?$/.exec(s);
  if (!m) return false;
  const [year, , month, day, ...clock] = m.slice(1).map((part) => Number(part ?? 0)) as [number, number, number, number, ...number[]];
  const leap = year % 4 === 0 && (year % 100 !== 0 || (year % 400 === 0 && year !== 0));
  return year <= 9999 && month <= 12 && day <= (month === 2 ? (leap ? 29 : 28) : [4, 6, 9, 11].includes(month) ? 30 : 31) && clock[0]! < 24 && clock[1]! < 60 && clock[2]! < 60;
};

/**
 * Whether text is a TIME, from -838:59:59 to 838:59:59, of days or none: `-12:30:00`, `1 10:05`, `100520`. A date
 * with its time has one too, but MySQL reads `2026-01-05`, or one that names a zone, as 00:20:26.
 */
export const isTime = (s: string): boolean => {
  const m = /^\s*-?(?:(\d\d?)\s+)?(\d{1,3}):(\d\d?)(?::(\d\d?(?:\.\d*)?))?\s*$/.exec(s) ?? /^\s*-?()(\d{0,3}?)(\d{0,2}?)(\d\d?(?:\.\d*)?)\s*$/.exec(s);
  if (!m) return /^\s*(?:\d{14}|\S+(?:T|\s+)[\d:]+)(?:\.\d*)?$/.test(s) && isDate(s);
  const [days, hours, minutes, seconds] = m.slice(1).map((part) => Number(part ?? 0)) as [number, number, number, number];
  return minutes < 60 && seconds < 60 && ((days * 24 + hours) * 60 + minutes) * 60 + seconds <= 3020399;
};

/**
 * A date's or a time's text, refused where it is no value `is` tells: MySQL reads it as NULL or as another in a cast
 * or a function, and as text in a comparison, with no error, so that `cast(:until as date) is null` turns a filter
 * off. Its `T` becomes a space, since MySQL ends a TIME at a `T` a driver writes into the statement.
 */
const held = (v: unknown, name: string, what: string, is: (s: string) => boolean): unknown =>
  typeof v !== "string" ? v : is(v) ? v.replace("T", " ") : refuse(name, `is ${what}, and MySQL has none that is ${describe(v)}, which it can read as NULL or as another.`);

/** A DATE. */
export const writeDate: Write = (v, name, bound) => writeWallClock(held(v, name, "a date", isDate), name, bound);

/** A DATETIME, which is also what MySQL calls the value of `cast(:v as time)` and `hour(:v)`, so that it reads the time 10:05:20 bound there as the date 2010-05-20, whose time is 00:00:00. */
export const writeDateTime: Write = (v, name, bound) => {
  if (typeof v === "string" && isTime(v) && !isDate(v)) refuse(name, `is a DATETIME, and MySQL can read the time ${describe(v)} as a date: write \`:${name}::time\` for a time.`);
  return writeWallClock(held(v, name, "a date", isDate), name, bound);
};

/** A TIMESTAMP's text, an instant: MySQL drops a `Z` and reads the rest in the session's time zone, where it takes `+00:00` at its word. */
export const instantText = (v: unknown): unknown => (typeof v === "string" ? v.replace("Z", "+00:00") : v);
export const writeInstant: Write = (v, name, bound) => instantText(writeDateTime(v, name, bound));

/** A value stored in a YEAR, which holds 0 and 1901 to 2155, as its number: MySQL stores 26 as 2026, and the text 0 as 2000. */
export const writeYear: Write = (v, name) => {
  if (v === null) return v;
  const year = /^\d+$/.test(String(v)) ? Number(v) : NaN;
  return year === 0 || (year >= 1901 && year <= 2155) ? year : refuse(name, `is a YEAR, 0 or 1901 to 2155; got ${describe(v)}.`);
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
