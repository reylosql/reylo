// SQL Server's readers of a column's value and writers of a parameter's, each its own export, so
// that a module imports the ones its statement uses (src/module.ts). What tedious gives of a date
// or a time, and takes for one, is its driver's to say (src/drivers-sqlserver.ts).
import type { Read, Write } from "./statement.ts";
import { bytesOf, DecodeError, describe, writeJson } from "./values.ts";
import { refuse } from "./writers.ts";

/** A `bigint` as a BigInt, from its digits. */
export const readBigInteger: Read = (v) => (typeof v === "string" || typeof v === "number" ? BigInt(v) : v);

/** A `decimal`, a `numeric`, a `money` or a `smallmoney` as its text, which a number can't hold every value of. */
export const readDecimal: Read = (v, name) => {
  if (typeof v === "string") return v;
  throw new DecodeError(`Column "${name}" is a SQL Server decimal, which tedious gave as ${describe(v)}: Reylo returns its exact text, which tedious gives with the pool's options.decimalAsString set to true.`);
};

/** The bytes a document holds as SQL Server writes them there, in base64. */
export const readWrittenBytes: Read = (v) => bytesOf(v, "base64");

/** A date and time or a time a document holds, where SQL Server leaves out a fraction of zeros and writes a zero offset as `Z`: with the `digits` its type has, and `+00:00`, as a column has them. */
export const readWrittenTime = (v: string, _?: string, digits = 0): string => {
  const end = v.charCodeAt(2) === 58 ? 8 : 19;
  const text = digits === 0 || v.charCodeAt(end) === 46 ? v : `${v.slice(0, end)}.${"0".repeat(digits)}${v.slice(end)}`;
  return text.endsWith("Z") ? `${text.slice(0, -1)}+00:00` : text;
};

/** A document from its text: one the statement built with `for json`, or a `json` column. */
export const readDocument: Read = (v) => (typeof v === "string" ? JSON.parse(v) : v);

/** A `tinyint`, a `smallint` or an `int`, which tedious binds as `Number(value) | 0`: a fraction would match the whole number under it. */
export const writeWhole: Write = (v, name) => (Number.isInteger(v) || typeof v === "bigint" ? v : refuse(name, `is a SQL Server integer, which takes a whole number; got ${describe(v)}.`));

/** A number, which SQL Server holds no NaN and no infinity of. */
export const writeNumber: Write = (v, name) => (typeof v === "number" && !Number.isFinite(v) ? refuse(name, `is ${v}, which its type holds no value for.`) : v);

/** A JSON value as its text. One the statement takes no NULL for is given null here, which is JSON's null. */
export const writeDocument: Write = (v, name) => (v === undefined ? refuse(name, "is missing, and the statement takes no null for it.") : (writeJson(v, "sqlserver", (why) => refuse(name, why)) ?? null));
