// Postgres's readers of a column's text and writers of a parameter's value, each its own export, so
// that a module imports the ones its statement uses (src/module.ts). A query defined by hand gets
// the same ones by its columns' and parameters' types (src/resolve.ts).
import type { Read, Write } from "./statement.ts";
import { DecodeError, ParameterError, describe, isLevel, postgresInterval, postgresYear, writeJson, zoned, type Kind } from "./values.ts";

/** Why a value is refused as the parameter `name`. */
const refuse = (name: string, why: string): never => {
  throw new ParameterError(`Parameter "${name}" ${why}`);
};

const asItIs: Read = (x: string) => x;

/**
 * An array's reader, each element read by `read`, from Postgres's text of it: `{a,"b,c",NULL,{d}}`,
 * optionally after its bounds (`[0:1]={...}`). An element is quoted when it holds the delimiter, a
 * brace, a quote, a backslash or white space, or is empty or the word NULL; inside quotes a
 * backslash escapes the next character. Postgres holds a column to no number of dimensions, so an
 * array of more than its type has (`depth`) is refused; under `allow_nested_arrays` its type has
 * any, and `depth` is infinite.
 */
export const arrayReader = (read: Read = asItIs, delim = ",", depth = 1): Read => (x: string, name) => {
  const n = x.length;
  let i = x[0] === "[" ? x.indexOf("=") + 1 : 0;
  const level = (at: number): unknown[] => {
    if (at > depth) throw tooDeep(name, depth);
    const out: unknown[] = [];
    if (x[++i] === "}") return i++, out;
    while (i < n) {
      if (x[i] === "{") out.push(level(at + 1));
      else if (x[i] === '"') {
        let text = "";
        let from = ++i;
        for (; i < n && x[i] !== '"'; i++) if (x[i] === "\\") (text += x.slice(from, i)), (from = ++i);
        out.push(read(text + x.slice(from, i++), name));
      } else {
        const from = i;
        while (i < n && x[i] !== delim && x[i] !== "}") i++;
        const text = x.slice(from, i);
        out.push(text === "NULL" ? null : read(text, name));
      }
      if (x[i++] === "}") return out;
    }
    return out;
  };
  return level(1);
};

/** The refusal of an array of more dimensions than its type has: an array column of one, or one the statement builds of arrays, whose own column holds more. */
const tooDeep = (column: string, depth: number) =>
  new DecodeError(
    `Column "${column}" holds an array of more than ${depth === 1 ? "one dimension, and its type has one" : `${depth} dimensions, and its type has ${depth}`}: Postgres doesn't enforce the dimensions a type declares. ${depth === 1 ? `Select to_jsonb("${column.replace(/"/g, '""')}")` : "Collect to_jsonb(<the array column>) instead"} to read it as JSON, or set allow_nested_arrays: true in .reylo.yaml to type it at any depth.`,
  );

/** A float: -0 as its text, since every driver writes the number as 0. */
export const writeFloat: Write = (v) => (Object.is(v, -0) ? "-0" : v);

/** A numeric's writer, which holds a NaN and an infinity only where its type does: a precision admits no infinity. */
export const numericWriter = (nan: boolean): Write => (v, name) => (typeof v === "number" && (nan ? Math.abs(v) === Infinity : !Number.isFinite(v)) ? refuse(name, `is ${v}, which its type, a numeric with a precision, holds no value for.`) : v);

/** A date or a timestamp, which has no zone, so it takes its wall-clock text and no Date. */
export const writeWallClock: Write = (v, name) =>
  v instanceof Date ? refuse(name, 'has no time zone, so it takes the wall-clock text ("2026-10-12 19:06:48.282", "2026-10-12"), not a Date: drivers write a Date\'s time in different zones (the app\'s, the server\'s or UTC).') : typeof v === "string" ? postgresYear(v) : v;

/** A timestamptz, an instant, so its text names its zone, as `.run()` returns one. */
export const writeInstant: Write = (v, name) =>
  v instanceof Date
    ? refuse(name, 'is a timestamptz, which takes the instant as a string that names its zone, as `.run()` returns one, not a Date: pass date.toISOString() ("2026-10-12T19:06:48.282Z").')
    : typeof v !== "string"
      ? v
      : zoned.test(v.trim())
        ? postgresYear(v)
        : refuse(name, `is a timestamptz, an instant, so a string for it names its zone ("2026-10-12T19:06:48.282Z", "2026-10-12 19:06:48+09"); got ${JSON.stringify(v)}, which the server would read in the session's time zone.`);

/** An interval's ISO 8601 text, a negative one as Postgres reads it. */
export const writeInterval: Write = (v) => (typeof v === "string" ? postgresInterval(v) : v);

/** Binary data, a Uint8Array alone: a string means other bytes on each database. */
export const writeBytes: Write = (v, name) =>
  v instanceof Uint8Array ? v : refuse(name, `is binary data, so it takes a Uint8Array (a Buffer is one), as \`.run()\` returns one; got ${describe(v)}. ${v instanceof ArrayBuffer ? "Wrap an ArrayBuffer in one: new Uint8Array(buffer)." : "Decode base64 or hex text into one first."}`);

/** A JSON value as its text. One the statement takes no NULL for is given null here, which is JSON's null. */
export const writeJsonText: Write = (v, name, bound) => {
  (bound.json ??= []).push(bound.values.length);
  return v === undefined ? refuse(name, "is missing, and the statement takes no null for it.") : (writeJson(v, "postgres", (message) => refuse(name, message)) ?? null);
};

/**
 * An array's writer: Postgres's literal of it, each element written by `write`. `element` is the
 * element's kind where a value of it is itself a JavaScript array (a vector, a polygon, JSON), which
 * tells an element from a level of the array around it (`isLevel`). An array parameter's elements
 * may not be null, as its type says: a NULL in `= any(:ids)` matches nothing.
 */
export const arrayWriter = (write?: Write, delim?: string, element: Kind = "text"): Write => (v, name, bound) => {
  if (!Array.isArray(v)) return v;
  // An element is part of the array's text, never a value of its own.
  const part = { ...bound };
  const level = (a: unknown[], path: string): unknown[] =>
    Array.from(a, (e, i) => {
      const at = `${path}[${i}]`;
      if (e === null || e === undefined) return refuse(name, `is an array whose elements may not be null, and the element at ${at} is. Leave it out of the array.`);
      return Array.isArray(e) && isLevel(element, e) ? level(e, at) : write ? write(e, name, part) : e;
    });
  return arrayLiteral(level(v, ""), delim);
};

/** Binary data as Postgres's hex form, `\x0102ff`. */
export function hexText(v: Uint8Array): string {
  let hex = "\\x";
  for (const byte of v) hex += (byte < 16 ? "0" : "") + byte.toString(16);
  return hex;
}

/** A bound value as the text Postgres reads, for a driver or a Standard Query that declares no parameter's type. */
export const textOf = (v: any): string | null =>
  v === null || v === undefined
    ? null
    : v instanceof Uint8Array
      ? hexText(v)
      : typeof v === "boolean"
        ? v ? "t" : "f"
        : Array.isArray(v)
          ? arrayLiteral(v)
          : typeof v === "object"
            ? v instanceof Date ? v.toISOString() : JSON.stringify(v)
            : Object.is(v, -0) ? "-0" : String(v);

/**
 * A Postgres array literal, written as pg writes one (`arrayString` in pg/lib/utils.js): a nested
 * array in braces, null as NULL, and every other element quoted, with `"` and `\` escaped. The
 * elements are separated by `delim`, the element type's delimiter: the server reads `{"a","b"}` as
 * one element of a `geometry[]`, whose delimiter is `:`.
 */
export const arrayLiteral = (array: readonly unknown[], delim = ","): string =>
  `{${Array.from(array, (v) => (v === null || v === undefined ? "NULL" : Array.isArray(v) ? arrayLiteral(v, delim) : `"${textOf(ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : v)!.replace(/[\\"]/g, "\\$&")}"`)).join(delim)}}`;
