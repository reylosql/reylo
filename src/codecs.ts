// The project file's `js.codecs`: for a family of values, the TypeScript type `.run()` returns them
// as and a parameter of that family takes, in place of the one representation of src/values.ts. A
// family is a kind of the type descriptor format (spec/index.ts). A codec reaches every position
// Reylo decodes itself: a row's columns, an array's elements, a Postgres row value's fields, a
// ClickHouse tuple's elements, by name or by place, and a map's pairs, a tagged union's value, a
// structured parameter's members. A ClickHouse Variant takes a codec only where every member is of
// its family, since its decoded value no longer says which member it is. Inside a JSON document a
// decimal, a date's or a time's text, and text of a type whose column is read as another value (bytes, a
// vector, a range, a network address, a money) take the codec a column of the type does, by the `format`
// its schema gives it (`textCodec`; src/values.ts, `numbersInJson`); any other value keeps the type
// JSON gives it. Every codec is exact or
// refuses a value it cannot hold: a number refuses a decimal a double does not hold, and a Temporal
// class refuses what no Temporal value is (`infinity`, MySQL's zero date, Postgres's `24:00:00`, an
// interval whose parts differ in sign). A 64-bit integer has no codec: a bigint is its one exact
// type, and a statement that wants a number or text casts it.
//
// A decimal may also be a value of a decimal library the project installs, named by its package
// (`decimal.js`, `bignumber.js`, `big.js`): the module imports the library from the app's own
// install, beside the `.sql` file, and hands its class to the run time (`libraries`), which builds
// each value from the decimal's exact text and binds a parameter as the text `toFixed()` writes.
//
// The build decides each column's codecs from its type descriptor, so that the module's declared
// type and the value `run` returns agree. The renderer (src/render.ts) applies a codec at each
// position it reaches outside JSON, and the module carries, for each column and parameter that
// holds one, a plan: where in its value each codec stands
// (`codecs`, by column name; a parameter's in its `inputs`). The run time decodes every value as
// src/values.ts does, then follows each plan, in one pass over the rows.
//
// This module runs in every generated module's process, so it names no Node type, and it reaches
// Temporal through `globalThis`, where a runtime that has none (Cloudflare Workers) is told so.
import { bareName, namedFields, type EngineType } from "./engine-type.ts";
import { fromHex, fromWkb, toHex, toWkb, type Geometry } from "./geojson.ts";
import { arrayWriter, writeDate, writeInterval } from "./postgres-values.ts";
import type { Write } from "./statement.ts";
import { columnKind, DecodeError, describe, duration, elementKind, isoYear, ParameterError, sameDecimal, textDecoder, vectorText, type Decoder, type Dialect, type JsonColumn, type JsonText, type Kind } from "./values.ts";

/** The `js.codecs` section as the engine parses it (engine/core/src/codecs.rs). */
export type Codecs = {
  readonly decimal?: "string" | "number" | DecimalLibrary;
  readonly bytes?: "Uint8Array" | "string";
  readonly date?: "string" | "Temporal.PlainDate";
  readonly time?: "string" | "Temporal.PlainTime";
  readonly datetime?: "string" | "Temporal.PlainDateTime";
  readonly instant?: "string" | "Temporal.Instant";
  readonly zoned_datetime?: "string" | "Temporal.ZonedDateTime";
  readonly duration?: "string" | "Temporal.Duration";
  readonly set?: "Set" | "Array";
  readonly vector?: "Array" | "TypedArray";
  readonly geometry?: "GeoJSON";
  readonly inet?: "string" | "ip-address";
};

type Family = keyof Codecs;

/** A decimal library `js.codecs.decimal` may name, by its package. */
export type DecimalLibrary = "decimal.js" | "bignumber.js" | "big.js";

/**
 * Each decimal library's class, and the package that holds its types where it ships none. The run time calls only what every version since years back has: the constructor
 * from a string, `toFixed()`, `isFinite()` and `isZero()`.
 */
export const DECIMAL_LIBRARIES: Readonly<Record<DecimalLibrary, { readonly type: string; readonly types?: string }>> = {
  "decimal.js": { type: "Decimal" },
  "bignumber.js": { type: "BigNumber" },
  "big.js": { type: "Big", types: "@types/big.js" },
};

/** A codec at one position: its family, and the type it gives where the family has more than one besides its default. */
export type Codec = "decimal:number" | `decimal:${DecimalLibrary}` | "bytes:string" | "date" | "time" | "datetime" | "instant" | "zoned_datetime" | "duration" | "set:array" | "vector:float32" | "vector:float16" | "geometry" | "inet:ip-address";

/**
 * Where a value's codecs stand: a codec for the value itself, or the parts that hold one, an
 * array's elements, a struct's or a structured parameter's fields by name, a tuple's elements by
 * their place (null where one holds none), a tagged union's value by its tag.
 */
export type Plan =
  | Codec
  | { readonly array: Plan }
  | { readonly fields: Readonly<Record<string, Plan>> }
  | { readonly elements: readonly (Plan | null)[] }
  | { readonly tags: Readonly<Record<string, Plan>> }
  | { readonly geometry: GeometryFormat; readonly srid: number };

/** How a database writes a geometry, which its plan names: PostGIS hex EWKB, MySQL's SRID and WKB. */
export type GeometryFormat = "postgres" | "mysql";

/**
 * The instances of a package's class, given the package's own type: one whose default export is the
 * class, or that is the class itself (`export =`). bignumber.js's declarations are the one or the
 * other by its version and the importing file's module format, and export the class by name in only
 * some of them.
 */
export type Instance<M> = M extends { default: new (...args: any) => infer V } ? V : M extends new (...args: any) => infer V ? V : never;

/** The TypeScript type of a value under each codec, which a parameter of it takes too; a SET's array is of its members' type (src/render.ts). */
export const CODEC_TYPE: Readonly<Record<Codec, string>> = {
  "decimal:number": "number",
  // Imported from the `.sql` file's own place, so it is the app's install of the library, by the
  // class's name, since a default import is a CommonJS package's namespace to TypeScript under `nodenext`.
  "decimal:decimal.js": `import("decimal.js").Decimal`,
  "decimal:bignumber.js": `import("reylo/module").Instance<typeof import("bignumber.js")>`,
  "decimal:big.js": `import("big.js").Big`,
  "bytes:string": "string",
  date: "Temporal.PlainDate",
  time: "Temporal.PlainTime",
  datetime: "Temporal.PlainDateTime",
  instant: "Temporal.Instant",
  zoned_datetime: "Temporal.ZonedDateTime",
  duration: "Temporal.Duration",
  "set:array": "string[]",
  "vector:float32": "Float32Array",
  "vector:float16": "Float16Array",
  // A geometry's GeoJSON type by its subtype (src/render.ts), from @types/geojson.
  geometry: `import("geojson").Geometry & { srid: number }`,
  "inet:ip-address": `import("ip-address").Address4 | import("ip-address").Address6`,
};

type TemporalName = "PlainDate" | "PlainTime" | "PlainDateTime" | "Instant" | "ZonedDateTime" | "Duration";

/** The Temporal class of each codec that gives one, as `Object.prototype.toString` names its values. */
const TEMPORAL: Partial<Readonly<Record<Codec, TemporalName>>> = { date: "PlainDate", time: "PlainTime", datetime: "PlainDateTime", instant: "Instant", zoned_datetime: "ZonedDateTime", duration: "Duration" };

/** The family each codec belongs to, which its setting is named by. */
const FAMILY: Readonly<Record<Codec, Family>> = {
  "decimal:number": "decimal",
  "decimal:decimal.js": "decimal",
  "decimal:bignumber.js": "decimal",
  "decimal:big.js": "decimal",
  "bytes:string": "bytes",
  date: "date",
  time: "time",
  datetime: "datetime",
  instant: "instant",
  zoned_datetime: "zoned_datetime",
  duration: "duration",
  "set:array": "set",
  "vector:float32": "vector",
  "vector:float16": "vector",
  geometry: "geometry",
  "inet:ip-address": "inet",
};

const isAddress = (t: EngineType): boolean => (t.kind === "union" ? t.members.every(isAddress) : t.kind === "string" && (t.format === "ipv4" || t.format === "ipv6"));

/**
 * The family of a value of type `t` that is no array, struct, map or tagged union, from the value
 * it is decoded to (src/values.ts, `columnKind`) and, where that does not say, its descriptor: a
 * duration (MySQL's `TIME` among them) and a time of day with no zone (a `timetz` is none). An
 * instant that keeps an offset per value is of a family of its own, since a `Temporal.Instant`
 * keeps the moment alone. SQLite has no date or time type, and enforces no declared type that names one
 * outside a STRICT table, which can declare none, so no SQLite value is of a date's family: a
 * column declared `DATETIME` may hold Unix time as well as text.
 */
function family(t: EngineType, dialect: Dialect): Family | undefined {
  if (t.kind === "duration") return "duration";
  // SQL Server's datetimeoffset.
  if (t.kind === "zoned_datetime") return "zoned_datetime";
  // pgvector's vectors and MySQL's VECTOR, each a one-dimensional array of non-null floats.
  if (t.kind === "array" && (dialect === "postgres" ? ["vector", "halfvec"] : dialect === "mysql" ? ["vector"] : []).includes(bareName(t))) return "vector";
  // ClickHouse's IPv4 and IPv6, each an address alone, and a Variant of the two.
  if (dialect === "clickhouse" && isAddress(t)) return "inet";
  // Postgres's network addresses, each an address and its prefix.
  if (dialect === "postgres" && t.kind === "union" && (bareName(t) === "inet" || bareName(t) === "cidr")) return "inet";
  // PostGIS's geometry and geography, and MySQL's GEOMETRY.
  if (t.kind === "geometry" && dialect !== "sqlite") return "geometry";
  const kind = columnKind(t, dialect);
  switch (kind) {
    case "decimal":
    case "money":
      return "decimal";
    case "bytes":
      return "bytes";
    case "date":
      return "date";
    case "timestamp":
      return "datetime";
    case "timestamptz":
      return "instant";
    case "text":
      return t.kind === "time" && !t.offset ? "time" : undefined;
    case "set":
      return "set";
    default:
      return undefined;
  }
}

/** The codec a value of type `t` takes itself, where the project's codecs give its family one other than the default. */
export function leafCodec(t: EngineType, dialect: Dialect, codecs: Codecs): Codec | undefined {
  const f = family(t, dialect);
  const v = f === undefined ? undefined : codecs[f];
  switch (f) {
    case "set":
      return v === "Array" ? "set:array" : undefined;
    case "vector": {
      // A halfvec's elements are 16-bit floats, of 5 exponent bits.
      const element = t.kind === "array" ? t.element.type : undefined;
      return v !== "TypedArray" ? undefined : element?.kind === "float" && element.exponent_bits === 5 ? "vector:float16" : "vector:float32";
    }
    case "decimal":
      return v === undefined || v === "string" ? undefined : `decimal:${v as "number" | DecimalLibrary}`;
    case "inet":
      return v === "ip-address" ? "inet:ip-address" : undefined;
    case "bytes":
      return v === "string" ? "bytes:string" : undefined;
    case undefined:
      return undefined;
    default:
      return v !== undefined && v !== "string" ? f : undefined;
  }
}

/**
 * The codec of text inside a JSON document whose schema gives it `format`, that of a column of the
 * type the format names: a database's own type (engine/core/src/schema.rs, `own_text`), or the one
 * JSON Schema's name or the OpenAPI registry's means. A `date-time` keeps an offset, as SQL Server's
 * datetimeoffset does, and is an instant on any other database. A time with an offset, `time` or
 * `postgres-timetz`, is of no family. Undefined where the project leaves the family a string. Text of a
 * type whose column gives another value is read as the column's is, whatever the project says.
 */
export function textCodec(format: unknown, dialect: Dialect, codecs: Codecs): JsonText | JsonColumn | undefined {
  const type = typeof format === "string" ? columnOf(format, dialect) : undefined;
  if (type !== undefined) {
    const column = columnKind(type, dialect), codec = planOf(type, dialect, codecs);
    return column === "text" && codec === undefined ? undefined : { column, ...(dialect === "postgres" ? {} : { base64: true as const }), ...(codec === undefined ? {} : { codec }) };
  }
  const named = typeof format === "string" && Object.hasOwn(FORMATS, format) ? FORMATS[format]! : undefined;
  const f = format === "date-time" && dialect === "sqlserver" ? "zoned_datetime" : named;
  return f !== undefined && codecs[f] !== undefined && codecs[f] !== "string" ? f : undefined;
}
/**
 * The type of the column whose text a format names, where the column's reader or a codec gives another
 * value: Postgres's text of it, and the base64 MySQL and SQL Server write inside a document for bytes. A
 * range of a type the database created has a format that says nothing of its bounds, and is its text.
 */
function columnOf(format: string, dialect: Dialect): EngineType | undefined {
  if (dialect === "sqlserver") return format === "byte" ? { kind: "bytes" } : undefined;
  if (dialect === "mysql") {
    if (format === "mysql-bit" || format === "mysql-bit(1)") return { kind: "array", label: "bit", element: { type: { kind: "boolean" } }, ...(format === "mysql-bit" ? {} : { size: { exact: 1 } }) };
    return /^mysql-(?:(?:var)?binary|(?:tiny|medium|long)?blob)$/.test(format) ? { kind: "bytes" } : undefined;
  }
  if (dialect !== "postgres") return undefined;
  if (format === "bytea") return { kind: "bytes" };
  const name = format.startsWith("postgres-") ? format.slice("postgres-".length) : "";
  if (name === "money") return { kind: "opaque", label: name };
  if (name === "inet" || name === "cidr") return CLASS_TYPES["inet:ip-address"]!.postgres;
  if (name === "vector" || name === "halfvec") return CLASS_TYPES[name === "vector" ? "vector:float32" : "vector:float16"]!.postgres;
  const range = /^(int4|int8|num|ts|tstz|date)(multi)?range$/.exec(name);
  if (range === null) return undefined;
  const subtype = SUBTYPES[range[1] as keyof typeof SUBTYPES];
  return range[2] === undefined ? { kind: "range", label: name, subtype } : { kind: "multirange", label: name, subtype };
}
/** The type of each built-in range's bounds, by its name's start. */
const SUBTYPES: Readonly<Record<"int4" | "int8" | "num" | "ts" | "tstz" | "date", EngineType>> = { int4: { kind: "integer", bits: 32 }, int8: { kind: "integer", bits: 64 }, num: { kind: "decimal" }, ts: { kind: "datetime" }, tstz: { kind: "instant" }, date: { kind: "date" } };

/** Whether a format is one of a date's, a time's or a duration's text (`textCodec`). */
export const isMoment = (format: string): boolean => Object.hasOwn(FORMATS, format);
const FORMATS: Readonly<Record<string, JsonText>> = {
  "date-time": "instant",
  "date-time-local": "datetime",
  date: "date",
  "time-local": "time",
  duration: "duration",
  "postgres-timestamptz": "instant",
  "postgres-timestamp": "datetime",
  "postgres-date": "date",
  "postgres-time": "time",
  "postgres-interval": "duration",
  // A TIMESTAMP is the session's wall-clock time, and a TIME runs past a day, as a column's do.
  "mysql-timestamp": "datetime",
  "mysql-datetime": "datetime",
  "mysql-date": "date",
  "mysql-time": "duration",
};

/**
 * Where the codecs of a value of type `t` stand, following the parts of it Reylo decodes itself
 * (`param`: a parameter's, whose structured members are fields too); undefined where none does.
 */
export function planOf(t: EngineType, dialect: Dialect, codecs: Codecs, param = false): Plan | undefined {
  if (!Object.keys(codecs).length) return undefined;
  const leaf = leafCodec(t, dialect, codecs);
  // A geometry's plan names how its database writes it, and the SRID a parameter without one
  // takes: the column's, PostGIS's 4326 for a geography that names none, else 0.
  if (leaf === "geometry") return { geometry: dialect as GeometryFormat, srid: t.kind === "geometry" ? (t.srid ?? (t.model === "geodetic" && dialect === "postgres" ? 4326 : 0)) : 0 };
  if (leaf !== undefined) return leaf;
  switch (t.kind) {
    case "array": {
      if (!columnKind(t, dialect).endsWith("[]") && !(param && t.element.type.kind === "struct")) return undefined;
      const element = planOf(t.element.type, dialect, codecs, param);
      return element === undefined ? undefined : { array: element };
    }
    case "tuple": {
      // A ClickHouse tuple without names is an array of its elements, each at its place.
      if (dialect !== "clickhouse") return undefined;
      const elements = t.elements.map((e) => planOf(e.type, dialect, codecs, param) ?? null);
      return elements.some((e) => e !== null) ? { elements } : undefined;
    }
    case "struct": {
      // A Postgres row value, a ClickHouse tuple with names and a structured parameter are objects of their fields.
      if (dialect !== "postgres" && dialect !== "clickhouse" && !param) return undefined;
      const fields = Object.fromEntries(namedFields(t).flatMap((f) => {
        const plan = planOf(f.type, dialect, codecs, param);
        return plan === undefined ? [] : [[f.name, plan]];
      }));
      return Object.keys(fields).length ? { fields } : undefined;
    }
    case "range":
    case "multirange": {
      // A Postgres range's two bounds.
      if (dialect !== "postgres") return undefined;
      const bound = planOf(t.subtype, dialect, codecs, param);
      if (bound === undefined) return undefined;
      const fields: Plan = { fields: { lower: bound, upper: bound } };
      return t.kind === "range" ? fields : { array: fields };
    }
    case "tagged_union": {
      // A tagged union's value, `{ tag, value }`, by the alternative its tag names.
      const plans = Object.fromEntries(t.alternatives.flatMap((a) => {
        const plan = planOf(a.type, dialect, codecs, param);
        return plan === undefined ? [] : [[a.tag, plan]];
      }));
      return Object.keys(plans).length ? { tags: plans } : undefined;
    }
    default:
      return undefined;
  }
}

/** A library a codec builds values with, which the module imports from the app's install: a decimal library, or ip-address. */
export type Library = DecimalLibrary | "ip-address";

/** The libraries a value's plan builds values with: the packages its module imports. */
export function planLibraries(plan: Plan, into = new Set<Library>()): Set<Library> {
  if (typeof plan === "string") {
    if (plan.startsWith("decimal:") && plan !== "decimal:number") into.add(plan.slice("decimal:".length) as DecimalLibrary);
    if (plan === "inet:ip-address") into.add("ip-address");
  } else if ("array" in plan) planLibraries(plan.array, into);
  else if ("geometry" in plan) {
    // GeoJSON is plain objects, typed by @types/geojson alone.
  } else if ("elements" in plan) {
    for (const p of plan.elements) if (p !== null) planLibraries(p, into);
  } else for (const p of Object.values("fields" in plan ? plan.fields : plan.tags)) planLibraries(p, into);
  return into;
}

// ---------------------------------------------------------------------------------------------
// The run time.

/** A value of a decimal library: whatever its class builds, which writes its every digit with no exponent through `toFixed()`. */
type DecimalValue = { toFixed(): string; isFinite?(): boolean; isZero?(): boolean };
/** A decimal library's class, which the module imports: decimal.js's and bignumber.js's tell their own values from others by a static check, which holds across two copies of the package. */
export type DecimalClass = (new (text: string) => DecimalValue) & { isDecimal?(v: unknown): boolean; isBigNumber?(v: unknown): boolean };
/** The class as a default import gives it: itself, or a module that holds it as its default, which is how TypeScript types a CommonJS package in an ES module (`"module": "nodenext"`). */
type DecimalImport = DecimalClass | { readonly default: DecimalClass };
const classOf = (given: DecimalImport | undefined): DecimalClass | undefined => (given as { readonly default?: DecimalClass } | undefined)?.default ?? (given as DecimalClass | undefined);
/** ip-address's module, which the module imports whole: its two classes. */
export type IpAddress = { Address4: new (text: string) => AddressValue; Address6: new (text: string) => AddressValue };
/** An ip-address value: its text as given, the prefix after a slash included, and its prefix's length. */
type AddressValue = { address: string; subnetMask: number; correctForm(): string };
/** The classes a module's codecs build values with, which it imports from the app's install: `decimal`, the class of `js.codecs.decimal`'s library, and `inet`, ip-address's module. */
export type Libraries = { readonly decimal?: DecimalImport; readonly inet?: IpAddress; /** The `TYPES` of the app's `mssql`, which a SQL Server module imports to bind each parameter as its type (src/drivers-sqlserver.ts). */ readonly mssql?: unknown };

/** A decimal library's codec's package. */
const libraryOf = (codec: Codec) => codec.slice("decimal:".length) as DecimalLibrary;

/** A decimal's text as an error shows it, its middle left out where it runs past 40 characters (a `numeric` holds 147455 digits). */
const shown = (text: string) => (text.length > 40 ? `${text.slice(0, 20)}…${text.slice(-12)}` : text);

/** The class a module's codec builds its values with, which the module was built to import. */
function decimalClass(codec: Codec, libraries: Libraries | undefined, name: string, what: "Column" | "Parameter"): DecimalClass {
  const cls = classOf(libraries?.decimal);
  if (cls === undefined) throw new (what === "Column" ? DecodeError : ParameterError)(`${what} "${name}" is a ${DECIMAL_LIBRARIES[libraryOf(codec)].type} by js.codecs.decimal in the project file, and this query's module imports no ${libraryOf(codec)}: build it again.`);
  return cls;
}

/**
 * The library's value of a decimal's exact text. A library builds every finite value exactly
 * whatever precision the app sets, but decimal.js's `maxE` and `minE` and bignumber.js's `RANGE`
 * turn a value past them into an infinity or zero without an error, and big.js holds no NaN or
 * infinity: each is refused, naming the column, rather than given as another value.
 */
function decimalOf(codec: Codec, cls: DecimalClass, text: string, column: string): DecimalValue {
  const library = libraryOf(codec);
  const { type } = DECIMAL_LIBRARIES[library];
  const special = /^[+-]?(?:nan|infinity)$/i.test(text.trim());
  let value: DecimalValue;
  try {
    value = new cls(text);
  } catch {
    throw new DecodeError(`Column "${column}" holds ${shown(text)}, which a ${type} cannot hold (js.codecs.decimal is ${library} in the project file). ${special ? `Map it in the statement (nullif(${column}, 'NaN')), or cast` : "Cast"} it to text (${column}::text) to read it as it is.`);
  }
  if (!special && value.isFinite !== undefined && (!value.isFinite() || (value.isZero!() && /[1-9]/.test(text)))) {
    const setting = library === "bignumber.js" ? "BigNumber.config({ RANGE })" : "Decimal.set({ maxE, minE })";
    throw new DecodeError(`Column "${column}" holds ${shown(text)}, which this ${type} turns into ${value.isFinite() ? "zero" : "an infinity"}: the app has narrowed ${library}'s range (${setting}) to less than the value, so Reylo refuses it rather than return another one. Widen the range, or cast the column to text (${column}::text) to read it exactly.`);
  }
  return value;
}

/** Whether `v` is a value of the codec's decimal library, from the module's own copy of it or another. */
function isDecimalValue(codec: Codec, cls: DecimalClass | undefined, v: unknown): v is DecimalValue {
  if (v === null || typeof v !== "object") return false;
  if (cls !== undefined && v instanceof cls) return true;
  const o = v as Record<string, unknown>;
  switch (libraryOf(codec)) {
    case "decimal.js":
      return cls?.isDecimal?.(v) ?? Object.prototype.toString.call(v) === "[object Decimal]";
    case "bignumber.js":
      return cls?.isBigNumber?.(v) ?? o._isBigNumber === true;
    default:
      // big.js has no check of its own: a value is its sign, exponent and digits.
      return typeof o.s === "number" && typeof o.e === "number" && Array.isArray(o.c) && typeof o.toFixed === "function";
  }
}

type TemporalClass = { from(text: string): unknown };

/** The global Temporal's class for a codec: a runtime without one is told which setting needs it. */
function temporalClass(codec: Codec, name: string, what: "Column" | "Parameter"): TemporalClass {
  const cls = (globalThis as unknown as { Temporal?: Record<string, TemporalClass | undefined> }).Temporal?.[TEMPORAL[codec]!];
  if (cls === undefined) throw new (what === "Column" ? DecodeError : ParameterError)(`${what} "${name}" is a Temporal.${TEMPORAL[codec]} by js.codecs.${FAMILY[codec]} in the project file, and this JavaScript runtime has no global Temporal. Run on one that has it, or set js.codecs.${FAMILY[codec]} to string.`);
  return cls;
}

/**
 * The ISO 8601 text of a date, or a date and time, as src/values.ts writes Postgres's: a year past
 * 9999 in ISO's extended form, and one before 1 (` BC`, year 1 − n) as ISO's year, which
 * Temporal reads; MySQL's and SQLite's space before the time as it is.
 */
function isoDate(text: string): string {
  const m = /^(\d{4,})(-.*?)( BC)?$/.exec(text);
  if (m === null) return text;
  const year = m[3] === undefined ? +m[1]! : 1 - +m[1]!;
  return `${isoYear(year)}${m[2]}`;
}

// The whole text each Temporal codec reads. Temporal's own parsers take more, and change it
// without an error (measured on Node 26.11: `23:59:60` is read as `23:59:59`, `08:00:00+02:00` as
// `08:00:00`, `2016-12-31T10:00` as the date `2016-12-31`, `20161231` as a date), so a value the
// driver gives in another form is refused rather than changed; the text src/values.ts writes always fits.
const SHAPE: Partial<Record<Codec, RegExp>> = /* @__PURE__ */ (() => {
  const day = String.raw`(?:\d{4}|[+-]\d{6})-\d\d-\d\d`;
  const clock = String.raw`\d\d:\d\d(?::[0-5]\d(?:\.\d{1,9})?)?`;
  return {
    date: new RegExp(`^${day}$`),
    time: new RegExp(`^${clock}$`),
    datetime: new RegExp(`^${day}[T ]${clock}$`),
    zoned_datetime: new RegExp(`^${day}[T ]${clock}(?:Z|[+-]\\d\\d:\\d\\d)$`),
    // An offset of before standard time has seconds, which Postgres writes inside a document.
    instant: new RegExp(`^${day}[T ]${clock}(?:Z|[+-]\\d\\d(?::?\\d\\d(?::[0-5]\\d)?)?)$`, "i"),
  };
})();

/** The value a position of `codec` holds, from the one src/values.ts decoded; null stays null, and an array is decoded element by element. `libraries`: the classes the module imports. `inside`: the text stands inside the column's JSON, there, which an error names. */
export function decodeCodec(codec: Codec, v: unknown, column: string, libraries?: Libraries, inside?: string): unknown {
  if (v === null || v === undefined) return v;
  // A vector is an array of numbers itself, its float32 or float16 values as the server stores
  // them, which its typed array holds exactly; any other array is a level of vectors, which in a
  // Postgres array of any depth may hold only nulls.
  if (VECTOR_CLASS[codec] !== undefined && Array.isArray(v)) return v.every((e) => typeof e === "number") ? vectorClass(codec, column, "Column").from(v as number[]) : v.map((e) => decodeCodec(codec, e, column, libraries));
  if (Array.isArray(v)) return v.map((e) => decodeCodec(codec, e, column, libraries));
  switch (codec) {
    case "set:array":
      // A SET's members, in the order the column declares them.
      return v instanceof Set ? [...v] : v;
    case "decimal:number": {
      if (typeof v !== "string") return v;
      const n = Number(v);
      // NaN and the infinities a `numeric` holds are numbers too; a finite value past a
      // double's range is not one of them.
      if (Number.isFinite(n) ? sameDecimal(v, n) : /^[+-]?(?:infinity|nan)$/i.test(v.trim())) return n;
      throw new DecodeError(`Column "${column}" holds ${v}, which a number cannot hold exactly (js.codecs.decimal is number in the project file), so Reylo refuses it rather than return a rounded value. Cast it to text in the statement (${column}::text) to read it exactly.`);
    }
    case "decimal:decimal.js":
    case "decimal:bignumber.js":
    case "decimal:big.js":
      return typeof v === "string" ? decimalOf(codec, decimalClass(codec, libraries, column, "Column"), v, column) : v;
    case "inet:ip-address": {
      if (typeof v !== "string") return v;
      const lib = libraries?.inet;
      if (lib === undefined) throw new DecodeError(`Column "${column}" is an ip-address Address4 or Address6 by js.codecs.inet in the project file, and this query's module imports no ip-address: build it again.`);
      // Postgres writes an address with its prefix where it is not the address's whole width.
      try {
        return v.includes(":") ? new lib.Address6(v) : new lib.Address4(v);
      } catch {
        throw new DecodeError(`Column "${column}" holds ${JSON.stringify(v)}, which ip-address does not read (js.codecs.inet is ip-address in the project file). Cast it to text in the statement (${column}::text) to read it as it is.`);
      }
    }
    case "bytes:string":
      return v instanceof Uint8Array ? base64(v) : v;
    default: {
      const cls = TEMPORAL[codec]!;
      const refuse = (shown: string) =>
        new DecodeError(`Column "${column}" holds${inside === undefined ? "" : `, inside its JSON${inside},`} ${shown}, which no Temporal.${cls} holds (js.codecs.${FAMILY[codec]} is Temporal.${cls} in the project file). ${inside === undefined ? `Map it in the statement (nullif(${column}, 'infinity')), or cast it to text (${column}::text)` : "Write it into the document as text (a cast to text), or read it out of a stored one with ->>,"} to read it as it is.`);
      if (typeof v !== "string") throw refuse(describe(v));
      const temporal = temporalClass(codec, column, "Column");
      // A MySQL TIME's text is one an interval's may be, and a Postgres column's interval is ISO 8601's already.
      let text = codec === "duration" ? duration(v) : v;
      const shape = SHAPE[codec];
      // Nearly every date is of the shape already, and only one of another year is written again.
      if (shape?.test(text) === false && !shape.test((text = isoDate(v)))) throw refuse(JSON.stringify(v));
      try {
        // The offset the value was written with is its time zone.
        if (codec === "zoned_datetime") return temporal.from(`${text}[${text.endsWith("Z") ? "+00:00" : text.slice(-6)}]`);
        return temporal.from(text);
      } catch (e) {
        if (e instanceof RangeError) throw refuse(JSON.stringify(v));
        throw e;
      }
    }
  }
}

const columnReaders = /* @__PURE__ */ new Map<Kind, Decoder>();
/** The value of text inside a document as a column of its type gives one: by the column's own reader, and then its codecs. */
export function decodeColumn({ column: kind, base64, codec }: JsonColumn, text: string, column: string, libraries?: Libraries): unknown {
  let read = columnReaders.get(kind);
  if (read === undefined) columnReaders.set(kind, (read = textDecoder(kind)));
  const v = base64 ? bytesOf(text, kind) : read(text);
  return codec === undefined ? v : decodePlan(codec, v, column, libraries);
}

/** The bytes MySQL writes inside a document as `base64:type15:…`, by their protocol type, and SQL Server as base64 alone, a BIT(1)'s as its truth value; text of neither form as it is. */
function bytesOf(text: string, kind: Kind): unknown {
  const m = /^(?:base64:type\d+:)?([A-Za-z0-9+/\s]*={0,2}\s*)$/.exec(text);
  if (m === null) return text;
  const bytes = fromBase64(m[1]!);
  return kind === "bool" ? bytes[0] !== 0 : bytes;
}

/** Whether a plan's value is an array itself, an array's, a tuple's or a vector's, so that an array element is one value of it, not a further level of a Postgres array. */
function nestsArray(plan: Plan): boolean {
  return typeof plan === "object" ? "array" in plan || "elements" in plan : VECTOR_CLASS[plan] !== undefined;
}

/** The typed array of each vector codec, as `Object.prototype.toString` names its values. */
const VECTOR_CLASS: Partial<Readonly<Record<Codec, "Float32Array" | "Float16Array">>> = { "vector:float32": "Float32Array", "vector:float16": "Float16Array" };

/** The global typed array a vector codec builds: a runtime without `Float16Array` (before Node 24) is told which setting needs it. */
function vectorClass(codec: Codec, name: string, what: "Column" | "Parameter"): { from(values: ArrayLike<number>): unknown } {
  const cls = (globalThis as unknown as Record<string, { from(values: ArrayLike<number>): unknown } | undefined>)[VECTOR_CLASS[codec]!];
  if (cls === undefined) throw new (what === "Column" ? DecodeError : ParameterError)(`${what} "${name}" is a ${VECTOR_CLASS[codec]} by js.codecs.vector in the project file, and this JavaScript runtime has none. Run on one that has it, or leave js.codecs.vector out.`);
  return cls;
}

/**
 * A value with its plan's codecs applied, wherever they stand in it. An object or an array the
 * plan reaches into is copied, never changed: a Standard Query's `decode` is handed a driver's own
 * rows, which it gives back as they came.
 */
export function decodePlan(plan: Plan, v: unknown, column: string, libraries?: Libraries): unknown {
  if (v === null || v === undefined) return v;
  if (typeof plan === "string") return decodeCodec(plan, v, column, libraries);
  if ("geometry" in plan) return decodeGeometry(plan, v, column);
  if ("array" in plan) {
    // An element may be an array itself, in a Postgres array of any depth.
    const element = (e: unknown): unknown => (Array.isArray(e) && !nestsArray(plan.array) ? e.map(element) : decodePlan(plan.array, e, column, libraries));
    return Array.isArray(v) ? v.map(element) : v;
  }
  if ("elements" in plan) return Array.isArray(v) ? v.map((e, i) => (plan.elements[i] == null ? e : decodePlan(plan.elements[i], e, column, libraries))) : v;
  if (typeof v !== "object") return v;
  if ("fields" in plan) {
    // A spread copies a field named `__proto__` as the own property it is, which an assignment then
    // reaches; a field the object lacks is left out, though `in` finds `__proto__` on every object.
    const o = { ...(v as Record<string, unknown>) };
    for (const [name, p] of Object.entries(plan.fields)) if (Object.hasOwn(o, name)) o[name] = decodePlan(p, o[name], column, libraries);
    return o;
  }
  const u = v as { tag?: unknown; value: unknown };
  const p = typeof u.tag === "string" ? plan.tags[u.tag] : undefined;
  return p === undefined ? u : { ...u, value: decodePlan(p, u.value, column, libraries) };
}

const tag = (v: unknown) => Object.prototype.toString.call(v);

/** A Temporal.Duration as MySQL's TIME reads it, `[-]H:MM:SS[.fffffffff]`, which holds hours and below. */
function mysqlTime(v: { sign: number; years: number; months: number; weeks: number; days: number; hours: number; minutes: number; seconds: number; milliseconds: number; microseconds: number; nanoseconds: number }, refuse: () => ParameterError): string {
  if (v.years || v.months || v.weeks) throw refuse();
  // Temporal keeps each field as it was given (`{ minutes: 90 }`, `{ milliseconds: 1500 }`), so the
  // text is written from the total, in BigInts, since a field may be past 2^53 in nanoseconds.
  const part = (n: number, unit: number) => BigInt(Math.abs(n)) * BigInt(unit);
  const micros = part(v.days, 86400000000) + part(v.hours, 3600000000) + part(v.minutes, 60000000) + part(v.seconds, 1000000) + part(v.milliseconds, 1000) + part(v.microseconds, 1) + BigInt(Math.abs(v.nanoseconds)) / BigInt(1000);
  // MySQL clips a TIME past 838:59:59 without an error.
  if (micros > BigInt(838 * 3600 + 59 * 60 + 59) * BigInt(1000000)) throw refuse();
  const seconds = Number(micros / BigInt(1000000));
  const fraction = String(Number(micros % BigInt(1000000))).padStart(6, "0").replace(/0+$/, "");
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${v.sign < 0 ? "-" : ""}${Math.floor(seconds / 3600)}:${pad(Math.floor(seconds / 60) % 60)}:${pad(seconds % 60)}${fraction && `.${fraction}`}`;
}

/** A number's digits with no exponent, which Reylo's check of a ClickHouse decimal refuses: `1e-7` is `0.0000001`. */
function digitsOf(n: number): string {
  const text = String(n);
  const m = /^(-?)(\d)(?:\.(\d+))?e([+-]\d+)$/.exec(text);
  if (m === null) return text;
  const digits = `${m[2]}${m[3] ?? ""}`;
  const exponent = +m[4]!;
  return `${m[1]}${exponent < 0 ? `0.${"0".repeat(-exponent - 1)}${digits}` : digits.padEnd(exponent + 1, "0")}`;
}

/** A decimal's text, which on MySQL may be no NaN or infinity: a DECIMAL holds neither, and MySQL reads the text `NaN` as 0 with a warning. */
function decimalText(text: string, name: string, dialect: Dialect): string {
  if (dialect === "mysql" && !/^[+-]?\d/.test(text)) throw new ParameterError(`Parameter "${name}" is ${text}, which MySQL holds no value for.`);
  return text;
}

/**
 * A value of `codec` as the driver binds it, the text or bytes its type reads: a Temporal value's
 * ISO 8601 text (on SQLite, a date and time with a space, as SQLite's own functions write it, for
 * a query defined by hand that names the codec; a duration for MySQL's TIME as its hours), base64's bytes, a number's digits, a decimal library's
 * value's every digit. Anything but the codec's type is refused, since TypeScript holds the
 * parameter to it.
 */
export function encodeCodec(codec: Codec, v: unknown, name: string, dialect: Dialect, libraries?: Libraries): unknown {
  if (v === null || v === undefined) return v;
  const refuse = (expected: string) => new ParameterError(`Parameter "${name}" takes ${expected}, as js.codecs.${FAMILY[codec]} in the project file says; got ${describe(v)}.`);
  // A SET's members as an array, which binds as the Set the run time writes as MySQL's text.
  if (codec === "set:array") {
    if (!Array.isArray(v) || !v.every((m) => typeof m === "string")) throw refuse("an array of the SET's members");
    return new Set(v);
  }
  // A vector takes its typed array alone, and binds as the numbers the driver writes as its text.
  const vector = VECTOR_CLASS[codec];
  if (vector !== undefined) {
    // A vector is its typed array here, so an array of anything but numbers is a level of vectors, as `decodeCodec` reads one.
    if (Array.isArray(v) && !v.every((e) => typeof e === "number")) return v.map((e) => encodeCodec(codec, e, name, dialect, libraries));
    if (tag(v) !== `[object ${vector}]`) throw refuse(`a ${vector}`);
    return Array.from(v as ArrayLike<number>);
  }
  if (Array.isArray(v)) return v.map((e) => encodeCodec(codec, e, name, dialect, libraries));
  switch (codec) {
    case "decimal:number":
      if (typeof v !== "number") throw refuse("a number");
      return decimalText(digitsOf(v), name, dialect);
    case "inet:ip-address": {
      // Its text as given, which Postgres reads with its prefix: a value of the module's copy of
      // ip-address, or another's, told by its fields.
      const lib = libraries?.inet;
      const o = v as Partial<AddressValue> | null;
      const ours = lib !== undefined && (v instanceof lib.Address4 || v instanceof lib.Address6);
      if (!ours && !(o !== null && typeof o === "object" && typeof o.address === "string" && typeof o.subnetMask === "number" && typeof o.correctForm === "function")) throw refuse("an ip-address Address4 or Address6");
      return (v as AddressValue).address;
    }
    case "decimal:decimal.js":
    case "decimal:bignumber.js":
    case "decimal:big.js": {
      // `toFixed()` with no digits writes every digit with no exponent, whatever the library's
      // display settings, where `toString()` writes 1e+40.
      if (!isDecimalValue(codec, classOf(libraries?.decimal), v)) throw refuse(`a ${DECIMAL_LIBRARIES[libraryOf(codec)].type} from ${libraryOf(codec)}`);
      return decimalText(v.toFixed(), name, dialect);
    }
    case "bytes:string": {
      if (typeof v !== "string" || !/^[A-Za-z0-9+/]*={0,2}$/.test(v) || v.length % 4 === 1) throw refuse("binary data as its base64");
      return fromBase64(v);
    }
    default: {
      const cls = TEMPORAL[codec]!;
      if (tag(v) !== `[object Temporal.${cls}]`) throw refuse(`a Temporal.${cls}`);
      // Postgres and MySQL keep microseconds at most, and would round what is past them.
      // SQL Server keeps tenths of one, and would cut the rest.
      if ((dialect === "postgres" || dialect === "mysql") && finerThan(codec, v, 1000)) {
        throw new ParameterError(`Parameter "${name}" holds ${String(v)}, a Temporal.${cls} past the microsecond, which ${dialect === "mysql" ? "MySQL" : "Postgres"} would round. Round it first: .round({ smallestUnit: "microsecond" }).`);
      }
      if (dialect === "sqlserver" && finerThan(codec, v, 100)) {
        throw new ParameterError(`Parameter "${name}" holds ${String(v)}, a Temporal.${cls} past 100 nanoseconds, which SQL Server would cut. Round it first: .round({ smallestUnit: "microsecond" }).`);
      }
      if (codec === "zoned_datetime") {
        const z = v as { calendarId: string; timeZoneId: string; offset: string; toString(options: object): string };
        if (z.calendarId !== "iso8601") throw new ParameterError(`Parameter "${name}" is in the calendar ${z.calendarId}, which its database keeps nothing of: pass .withCalendar("iso8601").`);
        if (!/^(?:[+-]|UTC$)/.test(z.timeZoneId)) throw new ParameterError(`Parameter "${name}" is in the time zone ${z.timeZoneId}, and its database keeps the offset alone: pass .withTimeZone(value.offset) to keep ${z.offset}.`);
        return z.toString({ timeZoneName: "never" });
      }
      if (codec === "duration" && dialect === "mysql") return mysqlTime(v as Parameters<typeof mysqlTime>[0], () => refuse("a Temporal.Duration a MySQL TIME holds, of days and less and within ±838:59:59"));
      const text = String(v);
      return dialect === "sqlite" && codec === "datetime" ? text.replace("T", " ") : text;
    }
  }
}

/**
 * A geometry as GeoJSON with its SRID, from what its database wrote: PostGIS's hex EWKB, or MySQL's
 * SRID and WKB.
 */
function decodeGeometry(plan: { geometry: GeometryFormat; srid: number }, v: unknown, column: string): unknown {
  const refuse = (why: string) => new DecodeError(`Column "${column}" holds ${why} (js.codecs.geometry is GeoJSON in the project file). Cast it to text in the statement (ST_AsText(${column})) to read it as it is.`);
  let bytes: Uint8Array;
  let srid = plan.srid;
  if (typeof v === "string") bytes = fromHex(v, refuse);
  else if (v instanceof Uint8Array) {
    bytes = v;
    if (plan.geometry === "mysql") {
      if (v.byteLength < 4) throw refuse(`${v.byteLength} bytes, too few for a MySQL geometry`);
      srid = new DataView(v.buffer, v.byteOffset, 4).getUint32(0, true);
      bytes = v.subarray(4);
    }
  } else return v;
  const read = fromWkb(bytes, srid, refuse);
  return { ...read.geometry, srid: read.srid };
}

/**
 * A GeoJSON geometry as its database reads it: PostGIS hex EWKB carrying its SRID, or MySQL's SRID
 * and WKB, of X and Y alone. Its `srid`, else the column's, is the value's SRID.
 */
function encodeGeometry(plan: { geometry: GeometryFormat; srid: number }, v: unknown, name: string): unknown {
  const refuse = (why: string) => new ParameterError(`Parameter "${name}" takes a GeoJSON geometry, as js.codecs.geometry in the project file says; got ${why}.`);
  if (v === null || typeof v !== "object" || Array.isArray(v)) throw refuse(describe(v));
  const given = (v as { srid?: unknown }).srid;
  if (given !== undefined && !(Number.isInteger(given) && (given as number) >= 0 && (given as number) <= 0xffffffff)) throw refuse(`an srid of ${describe(given)}, which is no SRID`);
  const srid = (given as number | undefined) ?? plan.srid;
  switch (plan.geometry) {
    case "postgres":
      return toHex(toWkb(v as Geometry, srid, true, refuse));
    case "mysql": {
      const wkb = toWkb(v as Geometry, 0, false, refuse);
      // ISO WKB counts a Z in thousands of its type code, which MySQL's geometries never have.
      if (new DataView(wkb.buffer).getUint32(1, true) >= 1000) throw refuse(`a geometry with Z coordinates, which MySQL keeps none of`);
      const out = new Uint8Array(4 + wkb.byteLength);
      new DataView(out.buffer).setUint32(0, srid, true);
      out.set(wkb, 4);
      return out;
    }
  }
}

/** Whether a Temporal value of `codec` holds a part of a second finer than `tick`, in nanoseconds, a microsecond at most. */
function finerThan(codec: Codec, v: unknown, tick: number): boolean {
  const t = v as { epochNanoseconds?: bigint; nanosecond?: number; nanoseconds?: number };
  if (codec === "instant") return t.epochNanoseconds! % BigInt(tick) !== BigInt(0);
  if (codec === "datetime" || codec === "zoned_datetime" || codec === "time") return t.nanosecond! % tick !== 0;
  return codec === "duration" && t.nanoseconds! % tick !== 0;
}

/** The writer of a value bound where no statement gives it a type: its codecs', then the one a parameter of its type has (src/resolve-postgres.ts, src/resolve-mysql.ts). */
function writerOf({ plan, kind }: Binding, dialect: Dialect): Write {
  const element = elementKind(kind);
  const own: Write | undefined = typeof plan === "string" && plan.startsWith("vector:") ? (v) => (Array.isArray(v) ? vectorText(v) : v) : dialect !== "postgres" ? undefined : element === "interval" ? writeInterval : /^(?:date|timestamp|timestamptz)$/.test(element) ? writeDate : undefined;
  const write = kind !== element && dialect === "postgres" && element !== "float" ? arrayWriter(own, ",", element) : own;
  return (v, name, bound) => {
    const coded = encodePlan(plan, v, name, dialect);
    return write ? write(coded, name, bound) : coded;
  };
}

/**
 * `js.codecs` for a clause's values (src/clauses-core.ts), which no statement gives a type: a
 * build step's module passes it to its query where its statement holds a value a codec gives
 * another type, so that an app none of whose statements has one bundles none of this module.
 */
export const codecRuntime = { bindingOf, writerOf };

/**
 * The codecs whose type is a class of its own, so that a value names its codec by its class alone,
 * and the type a parameter of each has on each database where a column takes the codec: what a
 * clause (src/clauses.ts) binds such a value as, through the path a parameter of a statement
 * takes. tests/codecs.test.ts holds each to `leafCodec`. SQLite has no column of these types, and
 * MySQL keeps no instant (its TIMESTAMP is the session's wall-clock time), no offset, no time of day (its
 * TIME is a duration) and no network address.
 */
export const CLASS_TYPES: Readonly<Partial<Record<Codec, Readonly<Partial<Record<Dialect, EngineType>>>>>> = /* @__PURE__ */ (() => ({
  date: { postgres: { kind: "date", label: "date" }, mysql: { kind: "date", label: "date" } },
  time: { postgres: { kind: "time", label: "time" } },
  datetime: { postgres: { kind: "datetime", label: "timestamp" }, mysql: { kind: "datetime", label: "datetime" } },
  instant: { postgres: { kind: "instant", label: "timestamptz" } },
  zoned_datetime: {},
  duration: { postgres: { kind: "duration", label: "interval" }, mysql: { kind: "duration", label: "time" } },
  ...Object.fromEntries((["decimal.js", "bignumber.js", "big.js"] as const).map((library) => [`decimal:${library}`, { postgres: { kind: "decimal", label: "numeric" }, mysql: { kind: "decimal", label: "decimal" } }])),
  "vector:float32": {
    postgres: { kind: "array", label: "vector", element: { type: { kind: "float", exponent_bits: 8, mantissa_bits: 23 } } },
    mysql: { kind: "array", label: "vector", element: { type: { kind: "float", exponent_bits: 8, mantissa_bits: 23 } } },
  },
  "vector:float16": { postgres: { kind: "array", label: "halfvec", element: { type: { kind: "float", exponent_bits: 5, mantissa_bits: 10 } } } },
  "inet:ip-address": { postgres: { kind: "union", label: "inet", members: [{ kind: "string", format: "ipv4" }, { kind: "string", format: "ipv6" }] } as EngineType },
}))();

/** The codec whose class `v` is a value of, told as a parameter of the codec tells it: a Temporal value, a decimal library's, a vector's typed array, an ip-address; undefined for any other value. */
function classCodec(v: unknown): Codec | undefined {
  if (v === null || typeof v !== "object") return undefined;
  const t = tag(v);
  for (const [codec, name] of Object.entries(TEMPORAL)) if (t === `[object Temporal.${name}]`) return codec as Codec;
  for (const [codec, name] of Object.entries(VECTOR_CLASS)) if (t === `[object ${name}]`) return codec as Codec;
  // bignumber.js's values hold big.js's fields too, so it is told first.
  for (const codec of ["decimal:decimal.js", "decimal:bignumber.js", "decimal:big.js"] as const) if (isDecimalValue(codec, undefined, v)) return codec;
  const o = v as Partial<AddressValue>;
  return typeof o.address === "string" && typeof o.subnetMask === "number" && typeof o.correctForm === "function" ? "inet:ip-address" : undefined;
}

/**
 * How a value whose class is a codec's type binds where no statement gives it a type, as a
 * clause's does: its plan, and the type and kind of a parameter of its codec on `dialect`, so that
 * it is written as that parameter's value is. An array, on Postgres, of such values all of one codec
 * binds as an array of that type. Undefined where `v` holds no such value; where it holds one
 * `dialect` has no column of, or an array mixes one with other values, what it is, for an error.
 */
function bindingOf(v: unknown, dialect: Dialect): Binding | string | undefined {
  if (!Array.isArray(v)) {
    const codec = classCodec(v);
    if (codec === undefined) return undefined;
    const what = `a ${VECTOR_CLASS[codec] ?? (TEMPORAL[codec] ? `Temporal.${TEMPORAL[codec]}` : codec.startsWith("decimal:") ? `${DECIMAL_LIBRARIES[libraryOf(codec)].type} from ${libraryOf(codec)}` : "network address from ip-address")}`;
    const type = CLASS_TYPES[codec]?.[dialect];
    return type === undefined ? what : { plan: codec, type, kind: columnKind(type, dialect), cast: castTo(codec, type, dialect) };
  }
  // The codecs of an array's values at every level, null ones left out.
  const codecs = new Set<Codec | undefined>();
  const leaves = (a: readonly unknown[]): void => a.forEach((e) => (Array.isArray(e) ? leaves(e) : e != null && codecs.add(classCodec(e))));
  leaves(v);
  if (!codecs.size || (codecs.size === 1 && codecs.has(undefined))) return undefined;
  const [codec] = codecs;
  if (codecs.size > 1 || dialect !== "postgres") return codecs.size > 1 ? "an array holding values of more than one type" : "an array";
  const element = bindingOf(v.flat(Infinity).find((e) => e != null), dialect);
  if (typeof element !== "object") return element;
  const type: EngineType = { kind: "array", element: { nullable: true, type: element.type } };
  return { plan: { array: codec! }, type, kind: columnKind(type, dialect), cast: ["", `${element.cast[1]}[]`] };
}

/**
 * A value bound where no statement gives it a type: its plan, the type and kind of a parameter of
 * its codec, and the SQL written on each side of its placeholder, a cast to that type, so that the
 * database reads the value as the type its class is rather than as whatever the SQL around it
 * takes (an instant beside a `date` would otherwise be cut to its day). The database then compares
 * it as it compares the two types.
 */
export type Binding = { readonly plan: Plan; readonly type: EngineType; readonly kind: string; readonly cast: readonly [string, string] };

/**
 * The cast of a placeholder to a codec's type: Postgres's by the type's name, MySQL's `CAST` to
 * its own type and the `to_vector` a statement's own VECTOR parameter takes. A MySQL decimal takes
 * none, since MySQL has no cast to a decimal of every precision, and a placeholder beside a decimal
 * is read as one; nor does a MySQL duration, since a prepared statement reads the text bound into
 * `cast(? as time)` as 00:00:00 where the duration is positive (MySQL 8.4).
 */
function castTo(codec: Codec, type: EngineType, dialect: Dialect): readonly [string, string] {
  if (dialect === "postgres") return ["", `::${bareName(type)}`];
  if (codec === "vector:float32") return ["to_vector(", ")"];
  return codec === "date" || codec === "datetime" ? ["cast(", ` as ${codec === "date" ? "date" : "datetime(6)"})`] : ["", ""];
}

export type CodecRuntime = typeof codecRuntime;

/** A parameter's value with its plan's codecs written as the driver binds them, wherever they stand in it. */
export function encodePlan(plan: Plan, v: unknown, name: string, dialect: Dialect, libraries?: Libraries): unknown {
  if (v === null || v === undefined) return v;
  if (typeof plan === "string") return encodeCodec(plan, v, name, dialect, libraries);
  if ("geometry" in plan) return encodeGeometry(plan, v, name);
  if ("array" in plan) {
    const element = (e: unknown): unknown => (Array.isArray(e) && !nestsArray(plan.array) ? e.map(element) : encodePlan(plan.array, e, name, dialect, libraries));
    return Array.isArray(v) ? v.map(element) : v;
  }
  if ("elements" in plan) return Array.isArray(v) ? v.map((e, i) => (plan.elements[i] == null ? e : encodePlan(plan.elements[i], e, name, dialect, libraries))) : v;
  if (typeof v !== "object") return v;
  if ("fields" in plan) {
    const o = { ...(v as Record<string, unknown>) };
    for (const [field, p] of Object.entries(plan.fields)) if (field in o) o[field] = encodePlan(p, o[field], name, dialect, libraries);
    return o;
  }
  const u = v as { tag?: unknown; value: unknown };
  const p = typeof u.tag === "string" ? plan.tags[u.tag] : undefined;
  return p === undefined ? u : { ...u, value: encodePlan(p, u.value, name, dialect, libraries) };
}

// Base64 through the runtime's own: Uint8Array's toBase64 and fromBase64 where it has them (Node
// 25 and later, Bun), Buffer where it is Node 24, and btoa and atob, which every runtime has.
type B64 = { prototype: { toBase64?: (this: Uint8Array) => string }; fromBase64?: (s: string) => Uint8Array };
type BufferClass = { from(data: Uint8Array | string, encoding?: string): Uint8Array & { toString(encoding: string): string } };
const U8 = Uint8Array as unknown as B64;
const NodeBuffer = /* @__PURE__ */ (() => (globalThis as { Buffer?: BufferClass }).Buffer)();
const g = globalThis as unknown as { btoa(s: string): string; atob(s: string): string };

function base64(bytes: Uint8Array): string {
  if (U8.prototype.toBase64) return U8.prototype.toBase64.call(bytes);
  if (NodeBuffer) return NodeBuffer.from(bytes).toString("base64");
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return g.btoa(s);
}

function fromBase64(text: string): Uint8Array {
  if (U8.fromBase64) return U8.fromBase64(text);
  if (NodeBuffer) return new Uint8Array(NodeBuffer.from(text, "base64"));
  return Uint8Array.from(g.atob(text), (c) => c.charCodeAt(0));
}
