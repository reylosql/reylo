// SQLite's readers of a column's value and writers of a parameter's, each its own export, so that a
// module imports the ones its statement uses (src/module.ts). Every driver gives each storage class
// as a JavaScript value, and only the build knows that a TEXT holds JSON or that an INTEGER is a
// truth value; and outside a STRICT table SQLite stores a value of any class in any column, so a
// reader refuses one its column's type does not allow. `exact` says the driver reads every INTEGER
// exactly (as a BigInt where a number can't): from any other, a whole number past 2^53 in a column
// that may hold an INTEGER can only be a rounded one.
import type { Read, Write } from "./statement.ts";
import { bigInteger, DecodeError, exactInteger, ParameterError, refuseTruth, toBytes, truth, writeJson } from "./values.ts";

/** 2^63: a whole number past it was a REAL, which no 64-bit INTEGER rounds to. */
const ROUNDED = 9223372036854775808;
const DIGITS = /^[+-]?\d+$/;

const TYPE_NAMES: Readonly<Record<string, string>> = { int: "number", float: "number", int8: "bigint", text: "string", bytes: "Uint8Array" };

/** The refusal of a value of a storage class its column's type does not allow. */
function refuseClass(column: string, kind: string, v: unknown): never {
  const size = v instanceof ArrayBuffer || ArrayBuffer.isView(v) ? v.byteLength : Array.isArray(v) ? v.length : 0;
  const held = typeof v === "string" ? `the text ${JSON.stringify(v.length > 40 ? `${v.slice(0, 40)}…` : v)}` : typeof v === "number" || typeof v === "bigint" ? `the number ${v}` : `a BLOB of ${size} byte${size === 1 ? "" : "s"}`;
  throw new DecodeError(
    `Column "${column}" is typed ${[...new Set(kind.split("|").map((k) => TYPE_NAMES[k] ?? k))].join(" | ")} and holds ${held}: outside a STRICT table SQLite stores a value of any type in any column, and Reylo refuses one its type does not allow rather than return it. Replace the value, or read what the column holds with cast(${column} as text).`,
  );
}

/** An INTEGER as a number. libSQL may hand over its digits. */
export const readInteger: Read = (v, name, exact) => {
  if (typeof v === "number") return exact || Math.abs(v) > ROUNDED ? v : exactInteger(v, name);
  if (typeof v === "bigint") return exactInteger(v, name);
  return typeof v === "string" && DIGITS.test(v) ? exactInteger(BigInt(v), name) : refuseClass(name, "int", v);
};

/** A BIGINT as a BigInt. */
export const readBigInteger: Read = (v, name, exact) =>
  typeof v === "bigint" ? v : typeof v === "number" && (Number.isSafeInteger(v) || (!exact && Number.isInteger(v))) ? bigInteger(v, name) : typeof v === "string" && DIGITS.test(v) ? BigInt(v) : refuseClass(name, "int8", v);

export const readText: Read = (v, name) => (typeof v === "bigint" ? String(v) : typeof v === "object" ? refuseClass(name, "text", v) : v);

/** A BOOLEAN, stored as 0 or 1. */
export const readTruth: Read = (v, name) => (typeof v === "object" ? refuseTruth(name, "a BLOB") : truth(v, name));

export const readDocument: Read = (v, name) => (typeof v === "string" ? JSON.parse(v) : typeof v === "bigint" ? exactInteger(v, name) : v);

/** A column of any other type, by its kind (src/values.ts): a REAL, a BLOB, one that may hold more than one class, and one with no declared type. */
export function classReader(kind: string): Read {
  const kinds = kind.split("|");
  const any = kinds.includes("unknown");
  const texts = any || kinds.includes("text");
  const blobs = any || kinds.includes("bytes");
  const numbers = any || kinds.some((k) => k === "int" || k === "float" || k === "int8");
  const integers = any || kinds.includes("int");
  // A NUMERIC column's text of digits is a number SQLite could not store as one.
  const digits = kinds.every((k) => k === "int" || k === "float") || (kinds.length === 3 && integers && kinds.includes("float") && texts) || (numbers && !texts);
  return (v, name, exact) => {
    switch (typeof v) {
      case "bigint":
        return numbers || texts ? exactInteger(v, name) : refuseClass(name, kind, v);
      case "number":
        if (!numbers && !texts) return refuseClass(name, kind, v);
        if (!exact && integers && Number.isInteger(v) && Math.abs(v) > Number.MAX_SAFE_INTEGER && Math.abs(v) <= ROUNDED) {
          throw new DecodeError(`Column "${name}" holds ${v}, a whole number past ±(2^53 - 1), which may be an INTEGER the driver already rounded, or a REAL: Reylo refuses it rather than return a value that may be rounded. Cast it in the statement, to text (cast(${name} as text)) to read an INTEGER exactly, or to real (cast(${name} as real)) to read a number.`);
        }
        return v;
      case "string":
        if (digits && DIGITS.test(v)) return exactInteger(BigInt(v), name);
        return texts ? v : refuseClass(name, kind, v);
    }
    return blobs ? toBytes(v) : refuseClass(name, kind, v);
  };
}

/** A whole number of an INTEGER parameter, and a truth value, as a BigInt: a driver binds a number as a REAL. */
export const writeInteger: Write = (v, name) => (typeof v === "boolean" ? BigInt(v) : typeof v === "number" && Number.isSafeInteger(v) ? BigInt(v) : writeValue(v, name, undefined as never));

/** A BIGINT column's parameter, whose place a client that binds no BigInt needs: only there do a wide value's digits store as the integer. */
export const writeBigInteger: Write = (v, name, bound) => {
  (bound.wide ??= []).push(bound.values.length);
  return writeInteger(v, name, bound);
};

/** Any other parameter's value: no NaN, which SQLite binds as NULL, and no BigInt past the 64 bits its integers hold, which its drivers wrap or bind as NULL. */
export const writeValue: Write = (v, name) => {
  if (Number.isNaN(v)) throw new ParameterError(`Parameter "${name}" is NaN, which SQLite holds no value for: it would be bound as NULL.`);
  if (typeof v === "bigint" && BigInt.asIntN(64, v) !== v) throw new ParameterError(`Parameter "${name}" is ${v}, outside the 64-bit integers SQLite holds (-2^63 to 2^63 - 1), so no SQLite driver binds it exactly.`);
  return typeof v === "boolean" ? BigInt(v) : v;
};

/** A JSON value as its text. One the statement takes no NULL for is given null here, which is JSON's null. */
export const writeDocument: Write = (v, name) => {
  const refuse = (message: string): never => {
    throw new ParameterError(`Parameter "${name}" ${message}`);
  };
  return v === undefined ? refuse("is missing, and the statement takes no null for it.") : (writeJson(v, "sqlite", refuse) ?? null);
};
