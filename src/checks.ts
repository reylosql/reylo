// The checks of a value a structured parameter's member (`:p::rows(…)`) or a cast one (`:p::type`)
// takes, before the statement runs: a value the database would round, truncate or read in a zone
// nobody chose is refused, and none is changed but a time finer than its type, which is cut to it. Each is its own export, so that a module names the
// ones its members' types need and an app's bundle holds no other: the engine writes the choice
// into the module (engine/cli/src/ts_pieces.rs), and `checkFor` and `castCheckFor` make it for a
// query defined by hand. `checkAny` takes any type, the rare ones with it.
import { asList, bareName, cutTime, holdsWholeArrays, isMysqlBits, isMysqlSet, namedFields, type EngineType, type JsonSchema } from "./engine-type.ts";
import { formats } from "./json-formats.ts";
import { validate, withDefaults, type Format } from "./json-schema.ts";
import { instantText, isDate, isTime } from "./mysql-values.ts";
import { bitsInteger, columnKind, delimiterOf, describe, EMPTY_LEVEL, geometric, given, hstoreText, isLevel, ParameterError, postgresInterval, postgresLiteral, postgresYear, RawJson as Raw, utf8Length, vectorText, wideInteger, writeJson, zoned } from "./values.ts";

type Dialect = "postgres" | "mysql" | "sqlite" | "clickhouse" | "sqlserver";
type Fail = (message: string) => never;
/** One value checked against its type, named as it is written, as the JSON the database reads; `fail` says why not. `schema` is a JSON member's. */
export type Check = (type: EngineType, written: string, v: unknown, dialect: Dialect, fail: Fail, schema?: JsonSchema) => unknown;

/** What a thrown value says: an error's message, anything else as its text, or its type where it has none. */
function thrown(e: unknown): string {
  if (e instanceof Error) return e.message;
  try {
    return String(e);
  } catch {
    return `a thrown ${typeof e}`;
  }
}

// ---------------------------------------------------------------------------------------------
// One kind of value each

/** A JSON value: JSON.stringify skips a function. A BigInt goes in as its digits (src/values.ts, `writeJson`), which also refuses the numbers its database holds none for. */
export const checkJson: Check = (_, written, v, __, fail) => {
  try {
    if (typeof v !== "bigint" && JSON.stringify(v, (_key, x: unknown) => (typeof x === "bigint" ? 0 : x)) === undefined) fail(`is ${written}, which holds a JSON value; got ${describe(v)}.`);
  } catch (e) {
    fail(`is ${written}, which holds a JSON value: ${thrown(e)}.`);
  }
  return v;
};

/** A JSON value held to its member's schema, whose defaults it takes (wiki/typed-json-params.md). `format` reads the schema's formats, where it has any. */
const held = (format?: Format): Check => (type, written, v, dialect, fail, schema) => {
  const filled = withDefaults(schema!, checkJson(type, written, v, dialect, fail), format);
  const failure = validate(schema!, filled, format);
  return failure ? fail(`${failure.path ? `at ${failure.path} ` : ""}${failure.message}.`) : filled;
};
export const checkSchema: Check = /* @__PURE__ */ held();
export const checkFormats: Check = /* @__PURE__ */ held(formats);

/** An enum of labels, exactly one of them: MySQL's JSON_TABLE reads other text as a label's position where it spells a number, and stores one it can't match as the empty error value with a warning alone. */
export const checkLabel: Check = (type, written, v, _, fail) => {
  const { values, label } = type as EngineType & { kind: "enum" }, labels = values.map((l) => l.value);
  if (typeof v === "string" && labels.includes(v)) return v;
  return fail(`is the enum ${label ?? written}, one of ${labels.map((l) => JSON.stringify(l)).join(", ")}; got ${describe(v)}.`);
};

/** A SET, as `.run()` returns one, or its labels joined by commas, written as that text. Each is one of the SET's: MySQL leaves out any other, and only a strict insert says so. */
export const checkSet: Check = (type, written, v, _, fail) => {
  const element = (type as EngineType & { kind: "array" }).element.type;
  const labels = element.kind === "enum" ? element.values.map((l) => l.value) : undefined;
  const members: unknown[] = v instanceof Set ? [...v] : typeof v === "string" ? (v === "" ? [] : v.split(",")) : fail(`is ${written}, a Set of its labels; got ${describe(v)}.`);
  for (const m of members) if (typeof m !== "string" || labels?.includes(m) === false) fail(`is ${written}, whose labels don't include ${describe(m)}.`);
  return members.join(",");
};

// BigInt calls, not literals: a project that type-checks these sources for a target below ES2020
// refuses a literal (TS2737), as lab/nextjs's ES2017 does.
type Range = readonly [bigint, bigint];
/** What an integer of `bits` holds: two's complement in its bits, or from 0 where it is unsigned. */
const rangeOf = (bits: number, unsigned = false): Range => {
  const half = BigInt(2) ** BigInt(bits - 1);
  return unsigned ? [BigInt(0), half * BigInt(2) - BigInt(1)] : [-half, half - BigInt(1)];
};

/** An integer of a stated width, SQLite's 64 bits whatever it is declared. */
export const checkInteger: Check = (type, written, v, dialect, fail) => {
  const { bits, unsigned } = type as EngineType & { kind: "integer" };
  const wide = wideInteger(type, dialect);
  const n = integer(dialect === "sqlite" ? rangeOf(64) : rangeOf(bits!, unsigned), wide, written, v, fail, dialect !== "postgres");
  // A 64-bit integer takes its digits too, as its parameter type says; it, and every SQLite
  // integer, is written as its digits, which JSON reads exactly: on Postgres as text, and
  // elsewhere as a number where it is one exactly, else as its digits written as they are,
  // whatever toJSON an app gives BigInt.
  if (!wide && dialect !== "sqlite") return Number(n);
  if (dialect === "postgres") return n.toString();
  const exact = Number(n);
  return Number.isSafeInteger(exact) ? exact : new Raw(n.toString());
};

/** A MySQL YEAR, which holds 0 and 1901 to 2155: JSON_TABLE reads 26 as 2026. */
export const checkYear: Check = (type, written, v, dialect, fail) => {
  const year = checkInteger(type, written, v, dialect, fail) as number;
  return year !== 0 && (year < 1901 || year > 2155) ? fail(`is ${written}, 0 or 1901 to 2155; got ${year}.`) : year;
};

/**
 * An integer in `range`, as a number, a BigInt or, where `digits`, a string of its digits.
 *
 * `truth`: MySQL and SQLite, where a truth value is an integer, and a TINYINT(1), BIT(1) or BOOLEAN
 * column returns a boolean, which goes back in as 1 or 0 (the round-trip rule, src/render.ts).
 */
function integer(range: Range, digits: boolean, written: string, v: unknown, fail: Fail, truth = false): bigint {
  let n: bigint;
  if (typeof v === "bigint") n = v;
  else if (typeof v === "boolean" && truth) n = BigInt(v ? 1 : 0);
  else if (typeof v === "number" && Number.isInteger(v)) {
    if (!Number.isSafeInteger(v)) fail(`is ${written}; ${v} is past 2^53 - 1, where a number stops being exact, so pass it as a BigInt${digits ? " or a string of digits" : ""}.`);
    n = BigInt(v);
  } else if (typeof v === "string" && /^[+-]?\d+$/.test(v.trim()) && digits) n = BigInt(v.trim());
  else return fail(`is ${written}, an integer; got ${describe(v)}.`);
  if (n < range[0] || n > range[1]) fail(`is ${written}, from ${range[0]} to ${range[1]}; got ${n}.`);
  return n;
}

/** A float. JSON has no number for NaN, an infinity or -0 (JSON.stringify writes null, null and 0). Postgres's float input reads each from its text; MySQL's and SQLite's JSON readers read -0 from `-0e0`, and SQLite's reads an infinity from a number past a double's range, as SQLite writes one. */
export const checkFloat: Check = (type, written, v, dialect, fail) => {
  const { nan, infinity }: { nan?: true; infinity?: true } = type.kind === "float" ? type : {};
  if (typeof v !== "number" || (Number.isNaN(v) && !nan) || (Math.abs(v) === Infinity && !infinity)) {
    return fail(`is ${written}, ${infinity ? (nan ? "a number" : "a number other than NaN") : nan ? "a finite number or NaN" : "a finite number"}; got ${describe(v)}.`);
  }
  if (Number.isFinite(v) && !Object.is(v, -0)) return v;
  if (dialect === "postgres") return Object.is(v, -0) ? "-0" : String(v);
  return new Raw(Object.is(v, -0) ? "-0e0" : v > 0 ? "9e999" : "-9e999");
};

export const checkBoolean: Check = (_, written, v, __, fail) => (typeof v === "boolean" ? v : fail(`is ${written}, true or false; got ${describe(v)}.`));

export const checkUuid: Check = (_, written, v, __, fail) =>
  typeof v === "string" && /^\{?[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}\}?$/i.test(v) ? v : fail(`is ${written}, a UUID in hexadecimal; got ${describe(v)}.`);

/** The length a type is written with, as `varchar(20)`. */
const lengthOf = (written: string): number | undefined => {
  const n = /\(\s*(\d+)\s*\)/.exec(written)?.[1];
  return n === undefined ? n : Number(n);
};

/** The length a text or bytes type states, or where it states none, as SQLite's never does, the one it is written with, but on Postgres, whose types state theirs and whose domains may be named anything. Its `name` and `"char"` hold bytes of the database's encoding, which their types can't say. */
function sizeOf(type: EngineType, written: string, dialect: Dialect): { most?: number | undefined; exact?: number | undefined; unit?: "byte" | "code_unit" | undefined } {
  if (type.kind !== "string" && type.kind !== "bytes") return {};
  const fixed = dialect === "postgres" && type.kind === "string" ? { name: 63, char: 1 }[type.label ?? ""] : undefined;
  if (fixed) return { most: fixed, unit: "byte" };
  const { exact, max = exact ?? (dialect === "postgres" ? undefined : lengthOf(written)), unit } = (type.size ?? {}) as { exact?: number; max?: number; unit?: "byte" | "code_unit" };
  return { most: max, exact, unit };
}

/** The bytes a text takes in the encoding its type names: one a character on a code page of single bytes, and on SQL Server's pages of two, two for all but ASCII, Shift JIS's half-width katakana and GBK's euro sign. Any other is UTF-8. */
export function bytesIn(encoding: string | undefined, v: string): number {
  if (/^(?:windows-|IBM)/.test(encoding ?? "")) return v.length;
  if (!/^(?:Windows-31J|GBK|EUC-KR|Big5)$/.test(encoding ?? "")) return utf8Length(v);
  const two = encoding === "Windows-31J" ? /[^\0-\x7f\uff61-\uff9f]/g : encoding === "GBK" ? /[^\0-\x7f\u20ac]/g : /[^\0-\x7f]/g;
  return v.length + (v.match(two)?.length ?? 0);
}

/** Text no longer than its type holds, as the database counts it: in characters (code points), and on SQL Server an `nvarchar` in UTF-16 code units and a `varchar` in bytes. */
export const checkText: Check = (type, written, v, dialect, fail) => {
  if (typeof v !== "string") return fail(`is ${written}, a string; got ${describe(v)}.`);
  // SQLite's dates, times and UUIDs are text, and the `(3)` of a `timestamp(3)` is its fraction's digits.
  if (dialect === "sqlite" && /^(?:date|time|uuid)/i.test(written)) return v;
  // Postgres writes a "char" past ASCII as its byte in octal.
  if (dialect === "postgres" && type.kind === "string" && type.label === "char" && /^\\[0-3][0-7]{2}$/.test(v)) return v;
  const { most, unit } = sizeOf(type, written, dialect);
  // No text has more characters than UTF-16 code units.
  if (most === undefined || (unit !== "byte" && v.length <= most)) return v;
  const held = unit === undefined ? [...v].length : unit === "code_unit" ? v.length : bytesIn((type as { encoding?: string }).encoding, v);
  if (held > most) fail(`is ${written}, at most ${most} ${unit === undefined ? "characters" : unit === "byte" ? "bytes" : "UTF-16 code units"}; got ${held}, which the database would refuse or cut.`);
  return v;
};

/** Binary data, which travels as hexadecimal text: Postgres's own `\x` form, and bare digits that MySQL's and SQLite's readers decode with unhex(). A `binary(4)` takes 4 bytes: a cast to one adds zero bytes to fewer. */
export const checkBytes: Check = (type, written, v, dialect, fail) => {
  if (!(v instanceof Uint8Array)) return fail(`is ${written}, binary data, a Uint8Array; got ${describe(v)}.`);
  const { most, exact } = sizeOf(type, written, dialect);
  if (most !== undefined && v.length > most) fail(`is ${written}, at most ${most} bytes; got ${v.length}, which the database would refuse or cut.`);
  if (exact !== undefined && v.length < exact) fail(`is ${written}, ${exact} bytes; got ${v.length}, which the database would add zero bytes to.`);
  let hex = dialect === "postgres" ? "\\x" : "";
  for (const byte of v) hex += (byte < 16 ? "0" : "") + byte.toString(16);
  return hex;
};

/** An instant: a string that names its zone, as `.run()` returns one; no Date. Finer than its type keeps, it is cut to it, as each time below is. */
export const checkInstant: Check = (type, written, v, dialect, fail) => {
  if (v instanceof Date) return fail(`is ${written}, which takes the instant as a string that names its zone, not a Date: pass date.toISOString() ("2026-10-12T19:06:48.282Z").`);
  if (typeof v === "string" && zoned.test(v.trim())) return cutTime(type, dialect === "postgres" ? postgresYear(v) : v);
  return fail(`is ${written}, an instant: a string that names its zone ("2026-10-12T19:06:48.282Z", "2026-10-12 19:06:48+09"); got ${describe(v)}, which the server would read in the session's time zone.`);
};

/** A date or a timestamp with no zone, as its text. */
export const checkDate: Check = (type, written, v, dialect, fail) => {
  if (typeof v === "string") return cutTime(type, dialect === "postgres" ? postgresYear(v) : v);
  return fail(`is ${written}, a wall-clock reading with no zone, which takes its text ("2026-10-12 19:06:48.282", "2026-10-12"), not a Date: drivers write a Date's time in different zones.${v instanceof Date ? "" : ` Got ${describe(v)}.`}`);
};

/** A MySQL DATE, DATETIME or TIME. JSON_TABLE makes one of the other's text, 2010-05-20 of `10:05:20` and 00:20:26 of `2026-01-05`, and ends a TIME at a `T`. */
export const checkClock: Check = (type, written, v, dialect, fail) => {
  const time = type.kind === "duration";
  if (typeof v === "string" && !(time ? isTime : isDate)(v)) fail(`is ${written}, and MySQL has none that is ${describe(v)}.`);
  if (time) return checkPlain(type, written, typeof v === "string" ? v.replace("T", " ") : v, dialect, fail);
  const text = checkDate(type, written, v, dialect, fail);
  return type.kind === "instant" ? instantText(text) : text;
};

/** An interval: `-P1D`, as `.run()` returns a negative one, in the form Postgres reads. */
export const checkInterval: Check = (type, written, v, _, fail) => (typeof v === "string" ? postgresInterval(cutTime(type, v)) : typeof v === "number" ? v : fail(`is ${written}; got ${describe(v)}.`));

/** A type the run time has no rule for (time, inet, …), which takes the text the database reads, and a number or a truth value as JSON writes them. */
export const checkPlain: Check = (type, written, v, _, fail) => (typeof v === "string" ? cutTime(type, v) : typeof v === "number" || typeof v === "boolean" ? v : fail(`is ${written}; got ${describe(v)}.`));

/**
 * A decimal, as a number or as its digits. One of precision p and scale s keeps `s` digits after the
 * point and `p` in all, whatever name its type goes by, a domain's too: a value with more decimals
 * would be rounded, so it is refused, and so is one with more digits before the point. NaN and the
 * infinities go where the type holds them (Postgres's numeric; a sized one holds NaN alone) as the
 * text `.run()` returns for them, which numeric's input reads, since JSON has no number for one.
 */
export const checkDecimal: Check = (type, written, v, _, fail) => {
  const special = typeof v === "number" ? (Number.isFinite(v) ? undefined : String(v)) : typeof v === "string" && ["NaN", "Infinity", "-Infinity"].includes(v) ? v : undefined;
  if (special !== undefined) {
    const { nan, infinity }: { nan?: true; infinity?: true } = type.kind === "decimal" ? type : {};
    if (!(special === "NaN" ? nan : infinity)) return fail(`is ${written}, which holds no ${special === "NaN" ? "NaN" : "infinity"}; got ${special}.`);
    return special;
  }
  let text: string;
  if (typeof v === "number") text = String(v);
  else if (typeof v === "string") text = v.trim();
  else if (typeof v === "bigint") text = v.toString();
  else return fail(`is ${written}, a decimal: a number or a string of its digits; got ${describe(v)}.`);
  const m = /^[+-]?(\d*)(?:\.(\d*))?(?:e([+-]?\d+))?$/i.exec(text);
  if (!m || !(m[1] || m[2])) return fail(`is ${written}, a decimal: a number or a string of its digits; got ${describe(v)}.`);
  // Postgres's money holds cents, which its type can't say: the session's locale does, held to be the C one (src/postgres-rare.ts).
  const { precision, max_scale: scale = 0 } = (type.kind === "opaque" ? { precision: 19, max_scale: 2 } : type) as { precision?: number; max_scale?: number };
  if (precision !== undefined) {
    // Its digits from the first to the last that isn't zero, and how many of all of them are after the point.
    const digits = m[1] + (m[2] ?? ""), after = (m[2] ?? "").length - Number(m[3] ?? 0);
    let first = 0, last = digits.length;
    while (first < last && digits[first] === "0") first++;
    while (last > first && digits[last - 1] === "0") last--;
    if (first < last) {
      const whole = precision - scale, count = (n: number) => `${n} digit${n === 1 ? "" : "s"}`;
      if (after - (digits.length - last) > scale) fail(`is ${written}, which keeps ${count(scale)} after the point, so ${text} would be rounded.`);
      if (digits.length - first - after > whole) fail(`is ${written}, which holds at most ${count(whole)} before the point; got ${text}.`);
    }
  }
  return typeof v === "bigint" ? v.toString() : v;
};

/** The type an array's elements are written as. */
const elementOf = (written: string): string => written.replace(/\s*\[\s*\]\s*$/, "");

/** A Postgres array of values `element` checks, none of which is a JavaScript array itself, so that an array there is a level. */
export const checkArray = (element: Check): Check => function list(type, written, v, dialect, fail): unknown {
  if (!Array.isArray(v)) return fail(`is ${written}, an array; got ${describe(v)}.`);
  return v.map((e, i) => {
    if (e === null) return null;
    if (Array.isArray(e) && !e.length) return fail(`is ${EMPTY_LEVEL}: element ${i + 1}.`);
    const at = (message: string) => fail(`element ${i + 1} ${message}`);
    return Array.isArray(e) ? list(type, written, e, dialect, at) : element((type as EngineType & { kind: "array" }).element.type, elementOf(written), e, dialect, at);
  });
};

// ---------------------------------------------------------------------------------------------
// The choice of one

/** The check of a type every value of which one kind's takes; none where only `checkAny` does. The engine makes the same choice (engine/cli/src/ts_pieces.rs, `check`). */
function own(type: EngineType, dialect: Dialect): Check | undefined {
  switch (type.kind) {
    case "json":
      return checkJson;
    case "enum":
      return type.type.kind === "string" ? checkLabel : undefined;
    case "array": {
      if (dialect === "mysql" && isMysqlSet(type)) return checkSet;
      const element = type.element.type;
      if (dialect !== "postgres" || !columnKind(type, dialect).endsWith("[]") || holdsWholeArrays(type) || element.kind === "json" || element.kind === "array") return undefined;
      const check = own(element, dialect);
      return check && checkArray(check);
    }
    case "uuid":
      return checkUuid;
    // A Postgres inet or cidr, an IPv4 or an IPv6 address, is its text.
    case "union":
      return dialect === "postgres" && columnKind(type, dialect) === "text" ? checkPlain : undefined;
    case "literal":
    case "struct":
    case "range":
    case "multirange":
    case "map":
    case "unknown":
    case "never":
      return undefined;
    case "integer":
      if (dialect === "mysql" && bareName(type) === "year") return checkYear;
      if (dialect === "sqlite" || type.bits !== undefined) return checkInteger;
      break;
    case "duration":
      if (dialect === "mysql") return checkClock;
  }
  switch (columnKind(type, dialect)) {
    case "float":
      return checkFloat;
    case "decimal":
    case "money":
      return checkDecimal;
    case "bool":
      return checkBoolean;
    case "text":
      return type.kind === "string" ? checkText : checkPlain;
    case "timestamptz":
      return checkInstant;
    case "timestamp":
    case "date":
      return dialect === "mysql" ? checkClock : checkDate;
    // A MySQL geometry is its bytes.
    case "bytes":
    case "geometry":
      return checkBytes;
    case "interval":
      return checkInterval;
    case "vector":
    case "hstore":
      return undefined;
  }
  return checkPlain;
}

/** Whether a schema names a format anywhere, which only `checkFormats` reads. */
export const hasFormat = (schema: unknown): boolean => schema !== null && typeof schema === "object" && Object.entries(schema).some(([key, v]) => (key === "format" && typeof v === "string") || hasFormat(v));

/** The check of a structured parameter's member. */
export const checkFor = (type: EngineType, dialect: Dialect, schema?: JsonSchema): Check => (schema === undefined ? (own(type, dialect) ?? checkAny) : hasFormat(schema) ? checkFormats : checkSchema);

/**
 * The check of a parameter written `:p::type` on MySQL or SQLite, whose cast turns a value it
 * cannot read into 0 or NULL instead of failing (`CAST('abc' AS SIGNED)` is 0, and SQLite's
 * `CAST('1.9' AS INTEGER)` is 1), against the type as written; the value is bound as it is. SQL
 * Server's CAST fails on a value it cannot read, and the parameter is bound as the cast's own type,
 * so the value is checked against that type, as any parameter's is.
 */
export function castCheckFor(written: string, type: EngineType, dialect: Dialect): Check {
  const base = baseOf(written);
  if (dialect !== "sqlserver") {
    if (dialect === "sqlite" ? /int/i.test(base) : mysqlBits(base) !== undefined) return checkIntegerCast;
    if (base === "uuid") return checkUuid;
    if (dialect === "mysql" && /^(?:date|time|datetime|timestamp)$/.test(base)) return checkClockCast;
  }
  return checkFor(type, dialect);
}

// ---------------------------------------------------------------------------------------------
// Casts

/** A cast's type without its size. */
const baseOf = (written: string): string => written.replace(/\s*\(.*$/, "");
/** The bits of MySQL's integer types as a `::` cast names them. */
const mysqlBits = (base: string): number | undefined => {
  const name = base.replace(/\s*unsigned$/, "") || "bigint", at = ["tinyint", "smallint int2", "mediumint", "int integer int4", "bigint int8 signed"].findIndex((names) => names.split(" ").includes(name));
  return at < 0 ? undefined : [8, 16, 24, 32, 64][at];
};

/** A value cast to an integer type. On SQLite every integer is 64 bits, whatever the cast calls it. */
export const checkIntegerCast: Check = (_, written, v, dialect, fail) => {
  const base = baseOf(written), bits = (dialect === "mysql" && mysqlBits(base)) || 64;
  integer(rangeOf(bits, dialect === "mysql" && base.endsWith("unsigned")), dialect === "mysql" && bits === 64, written, v, fail, true);
};

/**
 * A date, a time of day or both, as text MySQL's CAST reads without changing it; it turns other
 * text into NULL, an impossible date included. A fraction finer than the type keeps is cut after
 * (src/pieces.ts, `castWriter`).
 */
export const checkClockCast: Check = (_, written, v, __, fail) => {
  const base = baseOf(written);
  const example = base === "date" ? `"2026-10-12"` : base === "time" ? `"19:06:48"` : `"2026-10-12 19:06:48.282"`;
  if (typeof v !== "string") return fail(`is ${written}, which takes its text (${example}), not ${describe(v)}${v instanceof Date ? ": drivers write a Date's time in different zones" : ""}.`);
  const s = v.trim();
  const m =
    base === "time"
      ? /^(-?)(\d{1,3}):(\d{2})(?::(\d{2})(?:\.\d+)?)?$/.exec(s)
      : /^(\d{4})-(\d{2})-(\d{2})(?:(?:[T ])(\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?)?$/.exec(s);
  const ok = (() => {
    if (!m) return false;
    if (base === "time") return Number(m[2]) <= 838 && Number(m[3]) < 60 && Number(m[4] ?? 0) < 60;
    const [year, month, day] = [Number(m[1]), Number(m[2]), Number(m[3])];
    const days = new Date(Date.UTC(year, month, 0)).getUTCDate();
    if (month < 1 || month > 12 || day < 1 || day > days) return false;
    if (base === "date") return m[4] === undefined;
    return Number(m[4] ?? 0) < 24 && Number(m[5] ?? 0) < 60 && Number(m[6] ?? 0) < 60;
  })();
  if (!ok) fail(`is ${written}, as text like ${example}; got ${describe(v)}, which MySQL's CAST would make NULL or change.`);
};

// ---------------------------------------------------------------------------------------------
// Any type

/** A Postgres type by the name a message gives it: an array's is its element's, and that of a type that is one only in its values (`vector`, `bit`) its own. */
const castName = (t: EngineType): string => (t.kind === "array" && !/^[^_]/.test(bareName(t)) ? `${castName(t.element.type)}[]` : bareName(t) || t.kind);

/**
 * A Postgres row value as a JSON object of its fields, which the statement reads by their names. A field left
 * out, or undefined, is NULL.
 */
function rowValue(type: EngineType & { kind: "struct" }, v: unknown, fail: Fail): Record<string, unknown> {
  const name = type.label ?? "a row value", fields = namedFields(type), known = new Set(fields.map((f) => f.name));
  if (v === null || typeof v !== "object" || Symbol.iterator in v || v instanceof Date) return fail(`is ${name}, an object of its fields (${[...known].join(", ")}); got ${describe(v)}.`);
  const extra = Object.keys(v).find((key) => !known.has(key));
  if (extra !== undefined) fail(`is ${name}, which has no field ${JSON.stringify(extra)}; its fields are ${[...known].join(", ")}.`);
  // `fromEntries` defines each key, `__proto__` too.
  return Object.fromEntries(fields.flatMap((f) => {
    const field = given(v as Record<string, unknown>, f.name);
    if (field === undefined ? f.type.kind !== "never" || f.optional : field === null && f.type.kind !== "never") return [];
    return [[f.name, checkAny(f.type, castName(f.type), field, "postgres", (message) => fail(`is ${name}, whose field ${JSON.stringify(f.name)} ${message}`))]];
  }));
}

/** A value inside an array's text: quoted, with each quote and backslash escaped. */
const quoted = (text: string) => `"${text.replace(/["\\]/g, "\\$&")}"`;

/**
 * An element of a json[] member as the array's text holds it: its JSON text, as JSON.stringify writes it at its
 * index (its toJSON() read once, with that key), and NULL for null.
 */
function jsonElement(v: unknown, index: number, written: string, fail: Fail): string {
  const key = String(index);
  const of = written.replace(/\s*\[\s*\]\s*$/, "");
  let text: string | undefined;
  try {
    text = writeJson({ [key]: v }, "postgres", (message) => fail(`is ${message}`));
  } catch (e) {
    if (e instanceof ParameterError) throw e;
    return fail(`is ${of}, which holds a JSON value: ${thrown(e)}.`);
  }
  // `{}` where it writes no value at all, as for a toJSON() that returns undefined: a member holds JSON, never nothing.
  if (text === undefined || text === "{}") return fail(`is ${of}, which holds a JSON value; got ${describe(v)}.`);
  const element = text.slice(`{${JSON.stringify(key)}:`.length, -1);
  return element === "null" ? "NULL" : quoted(element);
}

/**
 * A whole array's text, from the value its check gave: each element in its checked form, a row
 * value, a range, a geometric type and a vector already its text, so that an array there is a level.
 */
function wholeText(t: EngineType & { kind: "array" }, v: readonly unknown[]): string {
  const element = t.element.type;
  return `{${v.map((e) => (e === null || e === undefined ? "NULL" : Array.isArray(e) ? wholeText(t, e) : quoted(Object.is(e, -0) ? "-0" : String(e)))).join(delimiterOf(element) ?? ",")}}`;
}

/** A value of any type: the ones with a check of their own by it, and the rare ones here. */
export const checkAny: Check = (type, written, v, dialect, fail) => {
  const check = own(type, dialect);
  if (check) return check(type, written, v, dialect, fail);
  const kind = columnKind(type, dialect);
  switch (type.kind) {
    case "literal":
      return checkAny(asList(type), written, v, dialect, fail);
    case "enum":
      return checkAny(type.type, written, v, dialect, fail);
    case "array": {
      // A segment and a polygon, as a Postgres row value and a geometric type below.
      if (dialect === "postgres" && ["lseg", "polygon"].includes(kind)) return postgresLiteral(type, v, (message) => fail(`is ${message}`));
      if (!kind.endsWith("[]")) break;
      if (!Array.isArray(v)) return fail(`is ${written}, an array; got ${describe(v)}.`);
      // The statement refuses a longer one too (engine/core/src/structured.rs, `carried`), naming no member.
      if (dialect === "mysql" && bareName(type) === "vector" && v.length > (lengthOf(written) ?? 2048)) return fail(`is ${written}, at most ${lengthOf(written) ?? 2048} floats; got ${v.length}.`);
      const element = elementOf(written), inner = type.element.type;
      // A level of a Postgres array is told from one element as a parameter tells it (src/values.ts).
      const each = columnKind(inner, dialect);
      // Each element of an array of whole arrays (a domain's over an array type) is one, whatever
      // it holds, and goes as its text, as a parameter of its own does: Postgres reads a JSON
      // array inside a member as one more dimension.
      const whole = dialect === "postgres" && holdsWholeArrays(type);
      // So does an array of documents, one of which may be an array itself.
      if (dialect === "postgres" && !whole && each === "json") return `{${v.map((e, i) => jsonElement(e, i, written, (message) => fail(`element ${i + 1} ${message}`))).join(",")}}`;
      return v.map((e, i) => {
        // A MySQL VECTOR, its one array here, holds no null.
        if (e === null && inner.kind !== "never" && dialect !== "mysql") return null;
        const at = (message: string) => fail(`element ${i + 1} ${message}`);
        if (inner.kind === "never") return checkAny(inner, element, e, dialect, at);
        if (whole) {
          const checked = checkAny(inner, element, e, dialect, at);
          return Array.isArray(checked) && inner.kind === "array" ? wholeText(inner, checked) : checked;
        }
        const level = dialect === "postgres" && Array.isArray(e) && isLevel(each, e);
        if (level && !e.length) return fail(`is ${EMPTY_LEVEL}: element ${i + 1}.`);
        return checkAny(level ? type : inner, level ? written : element, e, dialect, at);
      });
    }
    // A Postgres range and a geometric type, as the text its input reads, from its object.
    case "struct":
      if (dialect === "postgres" && geometric(type) === undefined) return rowValue(type, v, fail);
    case "range":
    case "multirange":
      if (dialect === "postgres") return postgresLiteral(type, v, (message) => fail(`is ${message}`));
      if (type.kind === "struct") return v;
      break;
    case "never":
      return fail(`is ${written}, which holds no value; got ${describe(v)}.`);
    case "map":
    case "unknown":
      if (kind !== "hstore") return v;
      break;
    case "union": {
      // A SQLite BOOLEAN takes the truth value it returns or a number, as its parameter does
      // (src/render.ts): the cast its reader writes would read text as the number its digits begin.
      if (kind === "bool") return typeof v === "boolean" || (typeof v === "number" && Number.isFinite(v)) ? v : fail(`is ${written}, true or false, or a number; got ${describe(v)}.`);
      // Either, where the database decides by the value. -0 tries a float member first, which keeps
      // its sign, where an integer member would write 0.
      for (const member of Object.is(v, -0) ? [...type.members].sort((a, b) => Number(b.kind === "float") - Number(a.kind === "float")) : type.members) {
        try {
          return checkAny(member, written, v, dialect, (message) => {
            throw new TypeError(message);
          });
        } catch {}
      }
      return fail(`is ${written}; got ${describe(v)}.`);
    }
  }
  // A MySQL BIT goes as the integer its bits make, as a parameter does (src/values.ts,
  // `bitsInteger`): JSON_TABLE reads a BIT column's value as an integer, and a string's as the
  // number its text spells. A BIT(1) takes the truth value `.run()` returns, or 1 or 0.
  if (dialect === "mysql" && type.kind === "array" && type.label === "bit") {
    if (!isMysqlBits(type)) return typeof v === "boolean" || v === 0 || v === 1 ? v : fail(`is ${written}, true or false, or 1 or 0; got ${describe(v)}.`);
    if (!(v instanceof Uint8Array)) return fail(`is ${written}, its bits' bytes, a Uint8Array; got ${describe(v)}.`);
    const width = type.size?.exact ?? 64;
    const bits = bitsInteger(v, width);
    if (bits === undefined) return fail(`is ${written}, at most ${width} bits; got bytes holding more, which the database would refuse.`);
    return typeof bits === "bigint" ? new Raw(bits.toString()) : bits;
  }
  // pgvector's vector and an hstore, as `.run()` returns each, written as the text its input reads.
  if (kind === "vector") {
    if (Array.isArray(v) && v.length > 0 && v.every((e) => typeof e === "number" && Number.isFinite(e))) return vectorText(v);
    return typeof v === "string" ? v : fail(`is ${written}, an array of finite numbers with one at least; got ${describe(v)}.`);
  }
  if (kind === "hstore") {
    if (v !== null && typeof v === "object") return hstoreText(v, (message) => fail(message.replace(/^is an hstore/, `is ${written}`)));
    return typeof v === "string" ? v : fail(`is ${written}, an object of its keys whose values are strings or null; got ${describe(v)}.`);
  }
  return checkPlain(type, written, v, dialect, fail);
};
