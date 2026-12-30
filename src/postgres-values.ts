// Postgres's readers of a column's text and writers of a parameter's value, each its own export, so
// that a module imports the ones its statement uses (src/module.ts). A query defined by hand gets
// the same ones by its columns' and parameters' types (src/resolve.ts).
import type { Bound, Read, Write } from "./statement.ts";
import { DecodeError, EMPTY_LEVEL, type Decoder, isArrayText, isLevel, postgresInterval, postgresYear, writeJson, type Kind } from "./values.ts";
import { refuse, writeInstant, writeWallClock } from "./writers.ts";

const asItIs: Read = (x: string) => x;

/**
 * An array's reader, each element read by `read`, from Postgres's text of it: `{a,"b,c",NULL,{d}}`,
 * optionally after its bounds (`[0:1]={...}`). An element is quoted when it holds the delimiter, a
 * brace, a quote, a backslash or white space, or is empty or the word NULL; inside quotes a
 * backslash escapes the next character. Postgres holds a column to no number of dimensions, so an
 * array of more than its type has (`depth`) is refused; under `allow_nested_arrays` its type has
 * any, and `depth` is infinite.
 */
export const arrayReader = (read: Read | Decoder = asItIs, delim = ",", depth = 1): Read => (x: string, name, parsed) => {
  // An array of documents a driver parsed itself (Bun.sql before 1.4.4).
  if (Array.isArray(x)) return x.map((e) => (e === null ? e : read(e, name, parsed)));
  // A migration may have retyped the column since the build: a text no array has is given as it is.
  if (!isArrayText(x)) return x;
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
        out.push(read(text + x.slice(from, i++), name, undefined, out, out.length));
      } else {
        const from = i;
        while (i < n && x[i] !== delim && x[i] !== "}") i++;
        const text = x.slice(from, i);
        out.push(text === "NULL" ? null : read(text, name, undefined, out, out.length));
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
    `Column "${column}" holds an array of more than ${depth === 1 ? "one dimension, and its type has one" : `${depth} dimensions, and its type has ${depth}`}: Postgres doesn't enforce the dimensions a type declares. ${depth === 1 ? `Select to_jsonb("${column.replace(/"/g, '""')}")` : "Collect to_jsonb(<the array column>) instead"} to read it as JSON, or, unless it holds JSON, set allow_nested_arrays: true in .reylo.yaml to type it at any depth.`,
  );

/** A float: -0 as its text, since every driver writes the number as 0. */
export const writeFloat: Write = (v) => (Object.is(v, -0) ? "-0" : v);

/** A numeric's writer, which holds a NaN and an infinity only where its type does: a precision admits no infinity. */
export const numericWriter = (nan: boolean): Write => (v, name) => (typeof v === "number" && (nan ? Math.abs(v) === Infinity : !Number.isFinite(v)) ? refuse(name, `is ${v}, which its type, a numeric with a precision, holds no value for.`) : v);

/** A date or a timestamp, whose year may be past the four digits Postgres reads one by. */
export const writeDate: Write = (v, name, bound) => (typeof v === "string" ? postgresYear(v) : writeWallClock(v, name, bound));

/** A timestamptz, whose text names its zone and whose year may be past four digits too. */
export const writeTimestamptz: Write = (v, name, bound) => (typeof (v = writeInstant(v, name, bound)) === "string" ? postgresYear(v) : v);

/** An interval's ISO 8601 text, a negative one as Postgres reads it. */
export const writeInterval: Write = (v) => (typeof v === "string" ? postgresInterval(v) : v);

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
  // What an element's writer notes of its own parameter says nothing of the array's.
  const part: Bound = { text: bound.text, values: bound.values, marks: bound.marks };
  const level = (a: unknown[], path: string): unknown[] =>
    Array.from(a, (e, i) => {
      const at = `${path}[${i}]`;
      if (e === null || e === undefined) return refuse(name, `is an array whose elements may not be null, and the element at ${at} is. Filter it out, or to write rows that hold nulls, pass one array of objects: as JSON, read with jsonb_to_recordset, or with ::rows(…).`);
      return Array.isArray(e) && isLevel(element, e) ? (e.length ? level(e, at) : refuse(name, `is ${EMPTY_LEVEL}: the one at ${at}.`)) : write ? write(e, name + at, part) : e;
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
