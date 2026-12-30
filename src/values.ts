// How Reylo represents a SQL value in JavaScript: one table, which the type renderer
// (src/render.ts) and the run time's readers (here, and in src/*-values.ts) all follow, so that the
// type a module declares and the value `run` returns
// cannot drift apart. Reylo sets every value's type itself, on every driver, whatever the app
// configured its driver to return: one representation per SQL type.
//
// A value's representation is its kind, by which a build step names each column's reader in the
// module (engine/cli/src/ts_pieces.rs), and a query defined by hand gives its columns (`columns`, as `[name, kind]`): `bool` is a boolean; `int` and `float` a number; `int8` a
// BigInt; `decimal` the exact decimal text; `money` a Postgres `money`'s exact decimal text too; `date` the text `YYYY-MM-DD`; `timestamp` the server's
// wall-clock text with `T` between the date and the time (a year of either outside 0000–9999 in
// ISO 8601's extended form, `+012345` or `-000001` for 2 BC); `timestamptz` the instant's ISO 8601 text
// in UTC, with `Z` and the server's fraction; `interval` an ISO 8601 duration with its sign in
// front; `json` the parsed value; `bytes` a Uint8Array (a Buffer is one); `vector` pgvector's
// `vector` or `halfvec` as an array of its numbers; `hstore` an hstore's keys as an object, each
// value a string or null; `text` the server's text, which every other type is (time, uuid, an
// enum's label, a row value whose fields are not known); `unknown` whatever the driver gives (a
// SQLite column with no declared type); `geometry` a MySQL GEOMETRY's bytes, which a driver may parse unless asked for them; `(…)` a Postgres row value of known fields as an object
// of them, each field listed as `[name, kind]` (`(["id","int8"],["name","text"])`); `point`,
// `line`, `lseg`, `box`, `path`, `polygon` and `circle` Postgres's geometric types as objects of
// their fields, as the type descriptor gives them; and `range:k` and `multirange:k` a range of `k`
// as an object of its bounds and a multirange as an array of them. `k[]` is an array of `k`, a NULL
// element `null`; `{k}` one whole array of kind `k` standing as an element of another, which
// Postgres writes as its own quoted text (an array of a domain over an array type, `{int[]}[]`);
// and `a|b` either (a MySQL expression whose type the bound value decides). No kind
// is a JavaScript Date. An array's text separates its elements with a comma, or with its element
// type's own delimiter (`:` for PostGIS's `geometry`), which a column carries beside its kind.
//
// This module runs in every generated module's process, so it names no Node type: a Buffer is
// reached through `globalThis` where one exists.
import type { Plan } from "./codecs.ts";
import { asList, bareName, holdsWholeArrays, isMysqlSet, namedFields, type EngineType, type JsonSchema } from "./engine-type.ts";
import { lastOfEach } from "./row.ts";

export type Dialect = "postgres" | "mysql" | "sqlite" | "clickhouse" | "sqlserver";

/** A scalar value's representation. */
export type ScalarKind = "bool" | "int" | "float" | "int8" | "decimal" | "money" | "text" | "date" | "timestamp" | "timestamptz" | "interval" | "json" | "bytes" | "vector" | "hstore" | Geometric | "enum" | "set" | "geometry" | "unknown";
/** Postgres's built-in geometric types, each an object of its fields (`point` is `{ x, y }`). */
export type Geometric = "point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle";
/**
 * What an object holds under a name, for a parameter or a row's member read by its name: its own
 * value, or one it inherits as data, as an instance of a class with getters gives. An inherited
 * function is no value (`constructor` and `toString`, which every object answers), and neither is
 * the prototype that `__proto__` reads: such a name the object does not hold is left out.
 */
export function given(from: Record<string, unknown>, name: string): unknown {
  const v = from[name];
  return v !== undefined && (typeof v === "function" || name === "__proto__") && !Object.hasOwn(from, name) ? undefined : v;
}

/** A column's kind as a module carries it: a scalar kind, `k[]` for an array of `k`, `{k}` for a whole array of kind `k` standing as an element, `a|b` for either, `(…)` for a Postgres row value of the fields it lists, `range:k` and `multirange:k` for a range of `k` and a multirange. */
export type Kind = string;
/** The output columns a module carries, in the statement's order; an array's `delimiter` where it is not a comma, or on ClickHouse, which has none, the column's type as the server names it. */
export type Columns = readonly (readonly [name: string, kind: Kind, delimiter?: string])[];

/**
 * What the run time reads inside a JSON value (src/render.ts, `jsonNumbers`): where it holds an
 * 64-bit integer, `"bigint"`, read as a BigInt as a column of one is; where it holds a number that
 * may be an integer wider than a double holds exactly, which is refused, `"integer"` for one of 64
 * bits, `"unsigned"` for one never below zero, or `"unbounded"` for one of any size, as a CHECK's
 * JSON Schema admits; where it
 * holds a decimal, `"decimal"`, read as its exact digits as a decimal column is, or
 * the codec `js.codecs.decimal` gives one (`decimal:number`, `decimal:decimal.js`, …), and
 * `"unrounded"` where one stands beside a value those would change, a number that is refused unless
 * it is the text's every digit; where it holds a date's or a time's text, the codec `js.codecs`
 * gives a column of its type (`JsonText`), and where it holds another type's, whose column's value is
 * no text, that column's own reader (`JsonColumn`); for an
 * array, `items` for its elements (`false` where they need nothing), the first of them by place in
 * `elements` where they differ, through nested arrays where `deep`, and `flat` where it is held to
 * one level; `keys` for an object's fields, `others` for every key they don't name; and `either`
 * where a place may hold values of different kinds, the readings of each (text, a number, an
 * array, an object), the value's own kind picking them, each in turn where a wide integer is refused
 * beside a decimal read as a number. A null element or named field skips the reading that applies
 * everywhere else, and no array is held to one level in a document that one of `nested` describes.
 */
export type JsonNumbers =
  | "bigint"
  | "integer"
  | "unsigned"
  | "unbounded"
  | "unrounded"
  | JsonDecimal
  | JsonText
  | JsonColumn
  | { readonly items: JsonNumbers | false; readonly elements?: readonly (JsonNumbers | null)[]; readonly deep?: true; readonly flat?: true }
  | { readonly keys: readonly (readonly [key: string, at: JsonNumbers | null])[]; readonly others?: JsonNumbers }
  | { readonly either: readonly JsonNumbers[]; readonly nested?: readonly JsonSchema[] };

/** A decimal inside a JSON value: its digits, or the codec `js.codecs.decimal` gives it (src/codecs.ts). */
export type JsonDecimal = "decimal" | `decimal:${string}`;

/** Text inside a JSON value of a date's or a time's format, by the codec `js.codecs` gives a column of its type (src/codecs.ts, `textCodec`). */
export type JsonText = "instant" | "zoned_datetime" | "datetime" | "date" | "time" | "duration";

/**
 * A value inside a JSON value that a column of its type gives as another value than the JSON, read as
 * that column's is: by the reader of the column's kind (src/pieces.ts, `columnNumbersReader`), and then the
 * codecs `js.codecs` gives the column (src/codecs.ts, `textCodec`). It is text there, or `of` a number or a
 * truth value, as MySQL and SQLite write the one for the other, or an object, as a geometry's GeoJSON is.
 * `digits` are those of a second's fraction the column's type has, where the database writes others: MySQL
 * always writes six, and SQL Server none of a fraction that is zero.
 */
export type JsonColumn = { readonly column: Kind; readonly codec?: Plan; readonly of?: "number" | "boolean" | "object"; readonly digits?: number };

/** The text Postgres writes inside a document for a decimal's NaN and infinities, which a decimal column's text is too. */
export const NON_FINITE_TEXT: readonly string[] = ["NaN", "Infinity", "-Infinity"];

/** A plan's readings, each of one kind of value. */
export const partsOf = (at: JsonNumbers): readonly JsonNumbers[] => (typeof at === "object" && "either" in at ? at.either : [at]);

/** The kind of a value, as a plan's readings tell them apart: a number or text, an array, an object. */
const kindOf = (v: unknown) => (v === null || typeof v !== "object" ? "leaf" : Array.isArray(v) ? "items" : "keys");
/** Whether a reading is of values of `kind`. */
const readsKind = (at: JsonNumbers, kind: string) => (typeof at === "string" || "column" in at ? kind === (isColumn(at) && at.of === "object" ? "keys" : "leaf") : kind in at);

export const isDecimal = (at: JsonNumbers | false | null | undefined): at is JsonDecimal => typeof at === "string" && (at === "decimal" || at.startsWith("decimal:"));

/** Whether a plan's reading is of text as a column's own reader reads it. */
export const isColumn = (at: JsonNumbers | false | null | undefined): at is JsonColumn => typeof at === "object" && at !== null && "column" in at;

/** Whether a plan's reading is of text, by its codec or as a column's. */
export const isText = (at: JsonNumbers | false | null | undefined): at is JsonText | JsonColumn => (isColumn(at) && at.of === undefined) || (typeof at === "string" && at !== "bigint" && at !== "unrounded" && !(at in WIDEST) && !isDecimal(at));

/** Whether a plan holds a reading `is` picks. */
export function holdsLeaf(at: JsonNumbers | false | null | undefined, is: (at: JsonNumbers) => boolean): boolean {
  if (!at) return false;
  if (typeof at === "string" || "column" in at) return is(at);
  if ("either" in at) return at.either.some((inner) => holdsLeaf(inner, is));
  if ("items" in at) return holdsLeaf(at.items, is) || (at.elements ?? []).some((inner) => holdsLeaf(inner, is));
  return at.keys.some(([, inner]) => holdsLeaf(inner, is)) || holdsLeaf(at.others, is);
}

/**
 * Whether the JSON inside a column of `kind` is read with its numbers' texts from the start
 * (`exactJson`), which only the JSON text keeps: where its plan holds a decimal, and where a document
 * inside an array or a row value holds a 64-bit integer. One that is the column's own value is read
 * again only where such an integer is past 2^53 - 1 (`numbersInJson`, `source`), which few are.
 */
export const readsExactly = (kind: Kind, at: JsonNumbers | null | undefined): boolean => holdsLeaf(at, (at) => at === "unrounded" || (at === "bigint" ? kind !== "json" : isDecimal(at)));

/**
 * Each array and object `exactJson` read, with the text of each number in it whose text JSON.parse
 * changes (more digits than a double holds, a decimal's trailing zeros, an exponent, -0), by its key
 * there, or null where it holds none.
 */
const numberTexts = new WeakMap<object, Record<string, string> | null>();

/**
 * Whether this runtime's JSON.parse hands a reviver each value's source text (Node 21 and later,
 * Bun, Deno, workerd); on a runtime whose JSON.parse doesn't, `exactJson` keeps no texts, and a
 * decimal inside JSON is refused.
 */
const SOURCE_TEXT = /* @__PURE__ */ (JSON.parse as (text: string, reviver: (key: string, value: unknown, context?: { source?: string }) => unknown) => unknown)("1.50", (_key, _value, context) => context?.source) === "1.50";

/**
 * A document read from its text with each number's text kept where JSON.parse would change it,
 * which a decimal inside it is read from (`numbersInJson`). JSON.parse reads the text and, where it
 * may change a number, a copy with each such number written as a string of its text; the two are
 * walked together. Only a query whose documents hold a decimal reads them this way. A document
 * nested deeper than the walk's stack holds, or whose copy would pass the longest string JavaScript
 * holds, is read without its texts, and a decimal in it refused. A document that is a number itself
 * is text of the array or the row value that `holder` is, at `key`, which keeps it there.
 */
export function exactJson(text: string, holder?: object, key?: string | number): unknown {
  if (!SOURCE_TEXT) return JSON.parse(text);
  const v: unknown = JSON.parse(text);
  if (typeof v === "number" && holder !== undefined) {
    let texts = numberTexts.get(holder) ?? null;
    if (text !== String(v)) (texts ??= Object.create(null) as Record<string, string>)[key!] = text;
    numberTexts.set(holder, texts);
  }
  if (v === null || typeof v !== "object") return v;
  try {
    const quoted = numbersQuoted(text);
    keepTexts(v, quoted === undefined ? v : JSON.parse(quoted));
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
    // Read afresh, since the walk may have marked part of `v` before the stack ran out.
    return JSON.parse(text);
  }
  return v;
}

/**
 * `text`, a document JSON.parse read, with each number whose text String() may not give back
 * written as a JSON string of that text: a fraction, an exponent, -0, or sixteen characters or more,
 * since every integer of fewer is exact in a double and String() writes it back the same. Undefined
 * where it holds none. Outside a string, JSON holds only numbers, `true`, `false`, `null`,
 * punctuation and whitespace, so a `-` or a digit there starts a number. Once one is written, each
 * string after it that is a value, not a key, is written empty, which keeps the copy short.
 */
function numbersQuoted(text: string): string | undefined {
  let quoted = "";
  let from = 0;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (c === 34) {
      const close = closingQuote(text, i);
      if (from !== 0 && !beforeColon(text, close + 1)) {
        quoted += `${text.slice(from, i)}""`;
        from = close + 1;
      }
      i = close;
      continue;
    }
    if (c !== 45 && (c < 48 || c > 57)) continue;
    let end = i + 1;
    // -0, the only integer whose text starts "-0", is one String() writes as 0.
    let plain = c !== 45 || text.charCodeAt(end) !== 48;
    for (; end < text.length; end++) {
      const d = text.charCodeAt(end);
      if (d >= 48 && d <= 57) continue;
      if (d !== 46 && d !== 101 && d !== 69 && d !== 43 && d !== 45) break;
      plain = false;
    }
    if (!plain || end - i >= 16) {
      quoted += `${text.slice(from, i)}"${text.slice(i, end)}"`;
      from = end;
    }
    i = end - 1;
  }
  return from === 0 ? undefined : quoted + text.slice(from);
}

/** The place of the quote that ends the string `text` opens at `open`: the first one not escaped by an odd run of backslashes. */
function closingQuote(text: string, open: number): number {
  for (let at = open; ; ) {
    at = text.indexOf('"', at + 1);
    // Text JSON.parse read closes every string it opens.
    if (at < 0) return text.length;
    let escapes = at;
    while (text.charCodeAt(escapes - 1) === 92) escapes--;
    if ((at - escapes) % 2 === 0) return at;
  }
}

/** Whether the first character from `at` on that is not whitespace is a colon, as after a key. */
function beforeColon(text: string, at: number): boolean {
  let c = text.charCodeAt(at);
  while (c === 32 || c === 10 || c === 13 || c === 9) c = text.charCodeAt(++at);
  return c === 58;
}

/**
 * Marks `v`, and each array and object in it, as read by `exactJson`, with the text of each number
 * in it that String() doesn't give back, which `quoted` (`numbersQuoted`, read by JSON.parse) holds
 * as a string at the same place.
 */
function keepTexts(v: object, quoted: object): void {
  let texts: Record<string, string> | null = null;
  const keep = (key: string | number, x: unknown, q: unknown) => {
    if (typeof x === "object" && x !== null) keepTexts(x, q as object);
    else if (typeof q === "string" && typeof x === "number" && q !== String(x)) (texts ??= Object.create(null) as Record<string, string>)[key] = q;
  };
  if (Array.isArray(v)) for (let i = 0; i < v.length; i++) keep(i, v[i], (quoted as unknown[])[i]);
  else for (const key of Object.keys(v)) keep(key, (v as Record<string, unknown>)[key], (quoted as Record<string, unknown>)[key]);
  numberTexts.set(v, texts);
}

/**
 * A value inside a document that the run time refuses, and where it stands, built up as the walk
 * returns: a number JSON.parse may have rounded, by the reading `at` that refuses it, the text of a
 * decimal a number doesn't hold (`"unrounded"`), or that of a value its codec refused, which says
 * why itself once it knows the place.
 */
class Refused {
  readonly value: any;
  readonly at: JsonNumbers;
  readonly path: string[] = [];
  constructor(value: string | number | boolean | object, at: JsonNumbers) {
    this.value = value;
    this.at = at;
  }
}

/**
 * The widest value an integer of each reading holds, as a double: a number past a 64-bit one's
 * inside a document is a float, which JSON.parse reads exactly, as a non-STRICT SQLite INTEGER
 * column may store one.
 */
const WIDEST = { integer: 9223372036854775808, unsigned: 18446744073709551616, unbounded: Infinity };

/** How a value's text inside a document, or the number, the truth value or the object it is, becomes the value its codec gives it (src/codecs.ts, `decodeCodec`) or its column's reader does, an error naming `where` in the document it stands. */
export type JsonCodec = (at: JsonLeaf, written: any, where?: string) => unknown;
/** A reading by a codec or by a column's reader. */
export type JsonLeaf = JsonDecimal | JsonText | JsonColumn;
/** `JsonCodec` of one reading, for any column. */
export type LeafReader = (written: any, column: string, where?: string) => unknown;

/**
 * What a walk of one value reads by, its column, its codecs and, where the plan holds
 * `nested`, whether a schema describes a value (src/json-schema.ts, `describes`), whether one of
 * them describes the document it is in, and whether it met an array of more dimensions than its
 * type has, which is refused once every number is read.
 */
type Walk = { readonly column: string; readonly codec: JsonCodec | undefined; readonly matches: ((schema: JsonSchema, v: unknown) => boolean) | undefined; nests: boolean; deeper: boolean };

/**
 * A parsed JSON value, held to its type at `at`: a Postgres array there is written with as many
 * levels as its value has, which Postgres doesn't hold to the one its type has, so one of more is
 * refused, naming `column`, as `withinDimensions` refuses a column's. A 64-bit integer is an exact
 * BigInt, as a column of one is, from its digits in `source`, the text the value was read from, where
 * it is past 2^53 - 1, which JSON.parse may have rounded. A number of another type past it is refused
 * where it may be such an integer. A decimal is
 * its exact digits, as the database wrote them, which `exactJson` kept, or the value `codec` gives
 * them where `js.codecs.decimal` names one, and a date's or a time's text is the value `codec` gives
 * it. A number whose digits are needed and that was read with no text kept (by a driver that parsed the
 * document itself) is refused rather than given rounded. Else the value is the JSON the database
 * wrote, which the run time leaves as it is.
 */
export function numbersInJson(v: unknown, at: JsonNumbers, column = "", codec?: JsonCodec, matches?: Walk["matches"], source?: string): unknown {
  const walk: Walk = { column, codec, matches, nests: false, deeper: false };
  let value: unknown;
  try {
    // A document that is a number has a text of its own nowhere but in `source`.
    const lone = typeof v === "number" && source !== undefined ? exactly(source) : undefined;
    try {
      value = lone === undefined ? read(v, at, walk, undefined, "") : read(lone[0], at, walk, lone, "0");
    } catch (e) {
      const again = lone === undefined && e instanceof Refused && e.at === "bigint" && source !== undefined ? exactly(source) : undefined;
      if (again === undefined) throw e;
      walk.deeper = false;
      value = read(again[0], at, walk, again, "0");
    }
  } catch (e) {
    if (!(e instanceof Refused)) throw e;
    const where = e.path.length ? ` at /${e.path.reverse().join("/")}` : "";
    if (isDecimal(e.at) ? typeof e.value === "string" : isText(e.at) || isColumn(e.at)) return codec!(e.at as JsonLeaf, e.value, where);
    if (typeof e.value === "string") throw new DecodeError(`Column "${column}" holds, inside its JSON${where}, the number ${e.value}, whose digits a JavaScript number wouldn't keep. A decimal may stand there beside a value of another type, so Reylo refuses it rather than return it rounded. Write the decimal into the document as text (a cast to text) to read it exactly.`);
    if (e.at === "bigint" && (!Number.isInteger(e.value) || Math.abs(e.value) > WIDEST.unsigned)) throw new DecodeError(`Column "${column}" holds, inside its JSON${where}, the number ${e.value}, and its type there is a 64-bit integer. Write it into the document as text (a cast to text) to read it as it is.`);
    if (e.at === "bigint" || isDecimal(e.at) || e.at === "unrounded") throw new DecodeError(`Column "${column}" holds, inside its JSON${where}, the ${e.at === "bigint" ? "integer" : "decimal"} ${e.at === "bigint" ? BigInt(e.value) : e.value}, whose digits were read as a JavaScript number before Reylo could read their text (by a driver that parses JSON itself, or a JavaScript runtime whose JSON.parse gives no source text), so it may have been another one. Write it into the document as text (a cast to text) to read it exactly.`);
    throw new DecodeError(`Column "${column}" holds, inside its JSON${where}, the integer ${Math.abs(e.value) < 1e21 ? BigInt(e.value) : e.value}, which is ${e.value < 0 ? "below -(2^53 - 1)" : "past 2^53 - 1"}, where JSON.parse rounds a number, so it may have been another one. Write it into the document as text, or read it out of a stored one with ->>, and pass that to BigInt().`);
  }
  if (walk.deeper) throw new DecodeError(`Column "${column}" holds, inside its JSON, a Postgres array of more than one dimension, and its type has one: Reylo types a Postgres array with one dimension, which Postgres doesn't enforce. Write to_jsonb(<the array>) into the document to read it as JSON, or set allow_nested_arrays: true in .reylo.yaml to type it at any depth.`);
  return value;
}

/**
 * The value `text` holds, read with its numbers' texts as the one item of an array, in which a lone
 * number has a text too; undefined for text that is no JSON, as a Postgres array's and a row value's.
 */
export function exactly(text: string): unknown[] | undefined {
  try {
    return exactJson(`[${text}]`) as unknown[];
  } catch {
    return undefined;
  }
}

/** One step of a pass over a parsed JSON value (`needsReading`): `v`, which `holder` holds at `key`. */
type Step = (holder: object, key: string | number, v: unknown, column: string) => boolean;

/**
 * Whether a parsed JSON value holds one that `numbersInJson` alone reads at `at`: an integer past
 * 2^53 - 1, which only the text it was parsed from holds, an array in an array a plan holds to its levels, or one its
 * reader refuses, whose error names its place. Few documents do, and asking costs a small part of the walk, so a
 * reader asks first (src/pieces.ts), by a function made for its plan. On its way it reads each other
 * value in place, once, so a document it stops in is read again from its text. Undefined where
 * `numbersInJson` reads every document: a decimal is read from its digits, and the schemas of `nested` are asked
 * which describes a document of the JSON the database wrote.
 */
export function needsReading(at: JsonNumbers, readerOf?: (at: JsonLeaf) => LeafReader): Step | undefined {
  return holdsLeaf(at, (at) => isDecimal(at) || at === "unrounded") || holdsNests(at) ? undefined : stepOf(at, readerOf);
}

/** Whether a plan asks its schemas which describes a document. */
function holdsNests(at: JsonNumbers | false | null | undefined): boolean {
  if (!at || typeof at === "string" || "column" in at) return false;
  if ("either" in at) return at.nested !== undefined || at.either.some(holdsNests);
  return "items" in at ? holdsNests(at.items) || (at.elements ?? []).some(holdsNests) : at.keys.some(([, inner]) => holdsNests(inner)) || holdsNests(at.others);
}

/** `needsReading`, for the values at one place. */
function stepOf(at: JsonNumbers, readerOf: ((at: JsonLeaf) => LeafReader) | undefined): Step {
  if (isColumn(at) || isText(at)) return readerOf === undefined ? () => false : readLeaf(writtenAs(at), readerOf(at));
  if (typeof at === "string") return at === "bigint" ? readWhole : holdsWide;
  if ("either" in at) {
    const each = at.either.map((inner) => [inner, stepOf(inner, readerOf)] as const);
    const text = each.find(([inner]) => isText(inner))?.[1];
    return (holder, key, v, column) => {
      // All the text at a place is read by one reading, whose value, a number too, is none of the others'.
      if (typeof v === "string") return text !== undefined && text(holder, key, v, column);
      const kind = kindOf(v);
      return each.some(([inner, step]) => readsKind(inner, kind) && step(holder, key, (holder as Record<string | number, unknown>)[key], column));
    };
  }
  const of = (inner: JsonNumbers | false | null | undefined): Step => (inner ? stepOf(inner, readerOf) : () => false);
  if ("items" in at) {
    const items = of(at.items), elements = (at.elements ?? []).map(of), first = elements.length;
    const levels = at.flat === true || at.deep === true;
    return (_, __, v, column) => {
      if (!Array.isArray(v)) return false;
      if (levels && v.some(Array.isArray)) return true;
      // Most lists hold numbers, whose check an engine runs without a call, here and in an object.
      if (items === holdsWide) for (let i = first; i < v.length; i++) { if (isWide(v[i])) return true; }
      else if (items === readWhole) for (let i = first; i < v.length; i++) { const x: unknown = v[i]; if (typeof x === "number") { if (!Number.isSafeInteger(x)) return true; v[i] = BigInt(x); } }
      else if (at.items) for (let i = first; i < v.length; i++) if (items(v, i, v[i], column)) return true;
      return elements.some((step, i) => step(v, i, v[i], column));
    };
  }
  const names = at.keys.map(([key]) => key), named = new Set(names), inner = at.keys.map(([, inner]) => of(inner)), others = of(at.others);
  return (_, __, v, column) => {
    // An array in another arm of a union has indexes, not object keys.
    if (v === null || typeof v !== "object" || Array.isArray(v)) return false;
    const o = v as Record<string, unknown>;
    for (let i = 0; i < names.length; i++) {
      const name = names[i]!, x = o[name], step = inner[i]!;
      if (step === readWhole && name !== "__proto__") {
        if (typeof x !== "number") continue;
        if (!Number.isSafeInteger(x)) return true;
        o[name] = BigInt(x);
      } else if (step === holdsWide ? isWide(x) : step(o, name, x, column)) return true;
    }
    return at.others !== undefined && Object.keys(o).some((key) => !named.has(key) && others(o, key, o[key], column));
  };
}

const isWide = (v: unknown): boolean => typeof v === "number" && (v > Number.MAX_SAFE_INTEGER || v < -Number.MAX_SAFE_INTEGER);
const holdsWide: Step = (_, __, v) => isWide(v);

/** A 64-bit integer as a BigInt, one past 2^53 - 1 left to the text it was read from. */
const readWhole: Step = (holder, key, v) => typeof v === "number" && (!Number.isSafeInteger(v) || !put(holder, key, BigInt(v)));

/** The JSON type of the values a reading of text or of a column's reads. */
const writtenAs = (at: JsonText | JsonColumn) => (typeof at === "string" ? "string" : (at.of ?? "string"));

/** A value of the JSON type `written` as its codec or its column's reader gives it, one that refuses it left to be refused with its place. */
const readLeaf = (written: string, reader: LeafReader): Step => (holder, key, v, column) => {
  if (typeof v !== written || (written === "object" && kindOf(v) !== "keys")) return false;
  try {
    const value = reader(v, column);
    return value !== v && !put(holder, key, value);
  } catch {
    return true;
  }
};

/** Whether `holder[key]` could be set: not `__proto__`, an own key JSON.parse made, which an assignment would not reach. */
function put(holder: object, key: string | number, v: unknown): boolean {
  if (key === "__proto__") return false;
  (holder as Record<string | number, unknown>)[key] = v;
  return true;
}

/** The digits of an integer JSON writes as a number, one of 64 bits as `1e17` and `9007199254740993.0` write it too; undefined for any other number. */
function wholeDigits(text: string): string | undefined {
  if (/^-?\d+$/.test(text)) return text;
  const m = /^(-?\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(text);
  if (m === null) return undefined;
  const written = `${m[1]}${m[2] ?? ""}`, kept = written.replace(/0+$/, ""), zeros = Number(m[3] ?? 0) - (m[2] ?? "").length + written.length - kept.length;
  if (zeros < 0 || zeros > 19) return undefined;
  const whole = `${kept}${"0".repeat(zeros)}`;
  return BigInt.asIntN(64, BigInt(whole)) === BigInt(whole) ? whole : undefined;
}

/** Whether every digit of a decimal's text survives as a double: the number's own shortest text is the same decimal. */
export function sameDecimal(text: string, n: number): boolean {
  const canonical = (s: string): string => {
    let sign = "";
    if (s[0] === "-" || s[0] === "+") (sign = s[0] === "-" ? "-" : ""), (s = s.slice(1));
    let [whole = "", frac = ""] = s.split(".");
    let exp = 0;
    const e = /[eE]([+-]?\d+)$/.exec(frac || whole);
    if (e) {
      exp = +e[1]!;
      if (frac) frac = frac.slice(0, e.index);
      else whole = whole.slice(0, e.index);
    }
    // The digits and where the point falls in them, then neither zero at either end.
    let digits = whole + frac;
    let point = whole.length + exp;
    const lead = digits.length - digits.replace(/^0+/, "").length;
    digits = digits.slice(lead).replace(/0+$/, "");
    point -= lead;
    if (digits === "") return "0";
    return `${sign}${digits}@${point}`;
  };
  return canonical(text) === canonical(String(n));
}

/** Whether a parsed JSON value holds an array in an array, asked without recursion, since JSON of any type may nest deeper than the stack. */
function holdsNested(v: unknown): boolean {
  for (const held = [v]; held.length; ) {
    const x = held.pop();
    if (x === null || typeof x !== "object") continue;
    for (const y of Object.values(x)) {
      if (Array.isArray(x) && Array.isArray(y)) return true;
      held.push(y);
    }
  }
  return false;
}

/** The value at `at` inside a document, which `holder` holds at `key` (none at the document's root). */
function read(v: unknown, at: JsonNumbers, walk: Walk, holder: object | undefined, key: string): unknown {
  if (typeof at === "object" && "either" in at) {
    const kind = kindOf(v);
    // All the text at a place is read by one reading, whose value, a number too, is none of the others'.
    const text = typeof v === "string" ? at.either.find(isText) : undefined;
    if (text !== undefined) return read(v, text, walk, holder, key);
    // Asked before a reading below turns the document's decimals into text.
    const outer = walk.nests;
    if (at.nested) walk.nests = holdsNested(v) && at.nested.some((schema) => walk.matches!(schema, v));
    for (const inner of at.either) if (readsKind(inner, kind)) v = read(v, inner, walk, holder, key);
    walk.nests = outer;
    return v;
  }
  if (at === "integer" || at === "unsigned" || at === "unbounded") {
    if (typeof v === "number" && Math.abs(v) > Number.MAX_SAFE_INTEGER && Math.abs(v) <= WIDEST[at]) throw new Refused(v, at);
    return v;
  }
  if (at === "bigint") {
    if (typeof v !== "number") return v;
    if (Number.isSafeInteger(v)) return BigInt(v);
    const texts = holder && numberTexts.get(holder);
    const text = texts === undefined ? "" : (texts?.[key] ?? String(v));
    const whole = wholeDigits(text);
    if (whole === undefined) throw new Refused(v, at);
    return BigInt(whole);
  }
  if (at === "unrounded") {
    if (typeof v !== "number") return v;
    const texts = holder === undefined ? undefined : numberTexts.get(holder);
    if (texts === undefined) throw new Refused(v, at);
    const text = texts?.[key];
    if (text !== undefined && !sameDecimal(text, v)) throw new Refused(text, at);
    return v;
  }
  if (isDecimal(at)) {
    // A number is its text as the database wrote it, and the text Postgres writes for NaN and the
    // infinities is the decimal's, as in a decimal column; any other value is left as it is.
    let text: string;
    if (typeof v === "number") {
      const texts = holder === undefined ? undefined : numberTexts.get(holder);
      if (texts === undefined) throw new Refused(v, at);
      text = texts?.[key] ?? String(v);
    } else if (typeof v === "string" && NON_FINITE_TEXT.includes(v)) text = v;
    else return v;
    return at === "decimal" ? text : coded(text, at, walk);
  }
  if (typeof at === "string" || "column" in at) return typeof v === writtenAs(at) && (typeof v !== "object" || kindOf(v) === "keys") ? coded(v as string | number | boolean | object, at, walk) : v;
  if (v === null || typeof v !== "object") return v;
  if ("items" in at) {
    if (!Array.isArray(v)) return v;
    // A JSON tuple that holds arrays can stand beside a SQL array in a union, which only the whole
    // document tells apart.
    if (at.flat === true && !walk.nests && v.some(Array.isArray)) walk.deeper = true;
    const { items, elements = [] } = at;
    // A Postgres array nests to any depth, each level an array; where its element is a JSON array
    // as well, an array is read as the element, since the two cannot be told apart.
    const nested = at.deep === true && !(typeof items === "object" && "items" in items);
    const end = items === false ? Math.min(elements.length, v.length) : v.length;
    for (let i = 0; i < end; i++) {
      const inner = i < elements.length ? elements[i]! : items;
      if (inner === null || inner === false) continue;
      try {
        v[i] = nested && Array.isArray(v[i]) ? read(v[i], at, walk, v, String(i)) : read(v[i], inner, walk, v, String(i));
      } catch (e) {
        if (e instanceof Refused) e.path.push(String(i));
        throw e;
      }
    }
    return v;
  }
  // An array in another arm of a union has indexes, not object keys.
  if (Array.isArray(v)) return v;
  const o = v as Record<string, unknown>;
  const each = (key: string, inner: JsonNumbers) => {
    let value: unknown;
    try {
      value = read(o[key], inner, walk, o, key);
    } catch (e) {
      if (e instanceof Refused) e.path.push(key.replace(/~/g, "~0").replace(/\//g, "~1"));
      throw e;
    }
    // `__proto__` is an own key JSON.parse made, which an assignment would not reach.
    if (key === "__proto__") Object.defineProperty(o, key, { value, writable: true, enumerable: true, configurable: true });
    else o[key] = value;
  };
  for (const [key, inner] of at.keys) if (inner !== null && Object.prototype.hasOwnProperty.call(o, key)) each(key, inner);
  if (at.others !== undefined) {
    const named = new Set(at.keys.map(([key]) => key));
    for (const key of Object.keys(o)) if (!named.has(key)) each(key, at.others);
  }
  return v;
}

/** A value's text, or the value as the database wrote it, as the codec or the column's reader at `at` gives it, refused with its place where that refuses it. */
function coded(written: string | number | boolean | object, at: JsonLeaf, walk: Walk): unknown {
  if (walk.codec === undefined) return written;
  try {
    return walk.codec(at, written);
  } catch (e) {
    throw e instanceof DecodeError ? new Refused(written, at) : e;
  }
}

/** JSON text the writer puts in as it is (src/rows.ts: a 64-bit integer's digits, a float's -0 or infinity). */
export class RawJson {
  readonly text: string;
  constructor(text: string) {
    this.text = text;
  }
}

/**
 * A value as the JSON text the database reads, written as JSON.stringify writes it (each value's
 * `toJSON()` read, a key whose value is undefined left out) but for the numbers JSON.stringify
 * writes as null or 0, the inverse of `numbersInJson`. -0 keeps its sign: `-0` on Postgres, which a
 * `json` value keeps as written (`jsonb` holds no -0), and `-0e0` on MySQL and SQLite, whose JSON
 * reads `-0` as the integer 0. An infinity goes in on SQLite as a number past a double's range, as
 * SQLite writes one. NaN, and an infinity on Postgres and MySQL, whose JSON holds no number for
 * one, are refused through `fail`, with the place in the value where each stands (`at /n`, after
 * `at`), rather than stored as null.
 */
export function writeJson(v: unknown, dialect: Dialect, fail: (message: string) => never, at = ""): string | undefined {
  const special = (n: unknown): n is number => typeof n === "number" && (!Number.isFinite(n) || Object.is(n, -0));
  // One pass of JSON.stringify, each such number written as its own text with JSON.rawJSON, so that
  // each value's `toJSON()` and getters are read once. The replacer sees a value after its
  // `toJSON()` and before a boxed number is unboxed, and each object's holder and key are kept, from
  // which a refusal names its place.
  // An app's `BigInt.prototype.toJSON` runs before any replacer sees the BigInt it turns into text
  // or a rounded number, so then the value is written by the algorithm below, which reads each
  // property once and a BigInt before its toJSON().
  // Found by its property, its own or one it inherits, whose getter runs only when JSON.stringify reads it.
  const bigintHook = "toJSON" in BigInt.prototype;
  if (rawJson !== undefined && !bigintHook) {
    const holders = new WeakMap<object, readonly [holder: object, key: string]>();
    // The JSON Pointer of `holder[key]`, after `at`: each key up to the outermost holder, JSON.stringify's own wrapper, which none keeps.
    const place = (holder: object, key: string): string => {
      const keys: string[] = [];
      for (let up = holders.get(holder); up !== undefined; up = holders.get(up[0])) {
        keys.push(key);
        key = up[1];
      }
      return at + keys.reverse().map((k) => `/${k.replace(/~/g, "~0").replace(/\//g, "~1")}`).join("");
    };
    // A refusal of `holder[key]`, whose message names its place: built only for a value refused.
    const refuse = (holder: object, key: string) => (message: string): never => {
      const where = place(holder, key);
      return fail(where ? `at ${where} ${message}` : message);
    };
    return JSON.stringify(v, function (this: object, key: string, x: unknown) {
      // A primitive JSON.stringify writes as it is, most of a document's values, needs nothing more.
      if (x === null || (typeof x !== "object" && typeof x !== "function" && typeof x !== "bigint" && !special(x))) return x;
      // A BigInt as its digits, as it stands or as a value's own toJSON() returns it.
      if (typeof x === "bigint") return rawJson(bigintText(x, "", dialect, refuse(this, key)));
      if (typeof x === "object") holders.set(x, [this, key]);
      // JSON.rawJSON takes a primitive's text alone, so a document's is read back: as JSON.parse
      // reads it where JSON.stringify writes that back as the same text, with no toJSON() of an
      // app's on the objects and arrays it makes, and else each number and string as its own text.
      if (x instanceof RawJson) {
        if (!("toJSON" in Object.prototype) && !("toJSON" in Array.prototype)) {
          const read: unknown = JSON.parse(x.text);
          if (JSON.stringify(read) === x.text) return read;
        }
        return JSON.parse(x.text, (_k, y: unknown, context?: { source?: string }) => ((typeof y === "number" || typeof y === "string") && context?.source !== undefined ? rawJson(context.source) : typeof y === "number" ? rawJson(String(y)) : y));
      }
      const n = x instanceof Number ? Number(x) : x;
      return special(n) ? rawJson(jsonNumber(n, "", dialect, refuse(this, key))) : x;
    });
  }
  // Without JSON.rawJSON, JSON.stringify's own text where no such number is in the value; else the
  // value written again by its algorithm, which reads each `toJSON()` a second time.
  let found = bigintHook;
  const plain = found
    ? undefined
    : JSON.stringify(v, (_key: string, x: unknown) => {
        if (typeof x === "bigint") {
          found = true;
          return null;
        }
        if (x instanceof RawJson || special(x instanceof Number ? Number(x) : x)) found = true;
        return x;
      });
  return found ? jsonOf("", v, at, (n, place) => (typeof n === "bigint" ? bigintText(n, place, dialect, fail) : jsonNumber(n, place, dialect, fail))) : plain;
}

/** The 64-bit integers MySQL and SQLite read from JSON as integers: SQLite's signed ones, and MySQL's signed and unsigned ones. */
const JSON_INTEGERS: Partial<Record<Dialect, readonly [bigint, bigint]>> = {
  sqlite: [/* @__PURE__ */ BigInt("-9223372036854775808"), /* @__PURE__ */ BigInt("9223372036854775807")],
  mysql: [/* @__PURE__ */ BigInt("-9223372036854775808"), /* @__PURE__ */ BigInt("18446744073709551615")],
};

/** A BigInt inside a document as its digits (`writeJson`), which a schema's `integer` takes (src/json-schema.ts); on MySQL and SQLite, one their JSON reads as a float is refused through `fail`. */
function bigintText(n: bigint, at: string, dialect: Dialect, fail: (message: string) => never): string {
  const range = JSON_INTEGERS[dialect];
  if (range !== undefined && (n < range[0] || n > range[1])) return fail(`${at ? `at ${at} ` : ""}is the BigInt ${n}, which ${dialect === "sqlite" ? "SQLite" : "MySQL"} reads from JSON as a float: its 64-bit integers run from ${range[0]} to ${range[1]}.`);
  return String(n);
}

/** JSON.rawJSON, which JSON.stringify writes as its text, where the runtime has it (Node 21 and later, Bun, Deno, workerd). */
const rawJson = /* @__PURE__ */ (() => (JSON as { rawJSON?: (text: string) => unknown }).rawJSON)();

/** A number inside a document as the database reads it (`writeJson`). */
function jsonNumber(n: number, at: string, dialect: Dialect, fail: (message: string) => never): string {
  if (Object.is(n, -0)) return dialect === "postgres" ? "-0" : "-0e0";
  if (Number.isFinite(n)) return String(n);
  if (dialect === "sqlite" && !Number.isNaN(n)) return n > 0 ? "9e999" : "-9e999";
  return fail(`${at ? `at ${at} ` : ""}is ${n}, which ${dialect === "mysql" ? "MySQL holds no value" : dialect === "sqlite" ? "SQLite holds no value" : "JSON holds no number"} for: write null or a string in its place.`);
}

/**
 * JSON.stringify's algorithm (SerializeJSONProperty), each number and BigInt written by `number` and each
 * place named by its JSON Pointer, `at`, for a runtime without JSON.rawJSON. It runs on a value
 * JSON.stringify has written once already (`writeJson`), which has thrown on a BigInt or a cycle.
 */
function jsonOf(key: string, value: unknown, at: string, number: (n: number | bigint, at: string) => string): string | undefined {
  if (value !== null && (typeof value === "object" || typeof value === "function")) {
    const toJSON = (value as { toJSON?: unknown }).toJSON;
    if (typeof toJSON === "function") value = Reflect.apply(toJSON, value, [key]);
  }
  if (value instanceof RawJson) return value.text;
  if (value instanceof Number) value = Number(value);
  else if (value instanceof String) value = String(value);
  // A boxed boolean is the one it holds, as JSON.stringify reads it, whatever its valueOf() says.
  else if (value instanceof Boolean) value = Boolean.prototype.valueOf.call(value);
  else if (isRawJson(value)) return value.rawJSON;
  if (typeof value === "number" || typeof value === "bigint") return number(value, at);
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  const o = value as Record<string, unknown>;
  if (Array.isArray(value)) return `[${Array.from({ length: value.length }, (_, i) => jsonOf(String(i), o[i], `${at}/${i}`, number) ?? "null").join(",")}]`;
  return `{${Object.keys(o)
    .flatMap((k) => {
      const text = jsonOf(k, o[k], `${at}/${k.replace(/~/g, "~0").replace(/\//g, "~1")}`, number);
      return text === undefined ? [] : [`${JSON.stringify(k)}:${text}`];
    })
    .join(",")}}`;
}

/** A value `JSON.rawJSON()` made, which JSON.stringify writes as its text. */
export function isRawJson(v: unknown): v is { rawJSON: string } {
  const is = (JSON as { isRawJSON?: (v: unknown) => boolean }).isRawJSON;
  return typeof is === "function" && is(v);
}

/** The TypeScript type of each scalar kind: what a value of that kind is at run time. */
const TS_TYPE: Readonly<Record<ScalarKind, string>> = {
  bool: "boolean",
  int: "number",
  float: "number",
  int8: "bigint",
  decimal: "string",
  money: "string",
  text: "string",
  date: "string",
  timestamp: "string",
  timestamptz: "string",
  interval: "string",
  // Any JSON value, the type `reylo` exports (src/render.ts).
  json: "Json",
  bytes: "Uint8Array",
  vector: "number[]",
  hstore: "Record<string, string | null>",
  // The geometric types' fields, as the type descriptor names them (engine/postgres pgtypes.rs).
  point: "{ x: number; y: number }",
  line: "{ a: number; b: number; c: number }",
  lseg: "{ x: number; y: number }[]",
  box: "{ high: { x: number; y: number }; low: { x: number; y: number } }",
  path: "{ closed: boolean; points: { x: number; y: number }[] }",
  polygon: "{ x: number; y: number }[]",
  circle: "{ center: { x: number; y: number }; radius: number }",
  // A MySQL ENUM's label, whose union its descriptor says (src/render.ts).
  enum: "string",
  // A MySQL SET's members, which MySQL keeps once each, in the order the column declares them.
  set: "Set<string>",
  // A GEOMETRY's bytes, `unknown` as the type of a value its WKB alone describes.
  geometry: "unknown",
  unknown: "unknown",
};

/**
 * The kind of a Postgres base type by its catalog name, for a value whose type a driver names
 * (src/postgres-live.ts; a value the engine typed takes its kind from its descriptor, `columnKind`). Every
 * type not named here is its text: Reylo owns every oid, so the driver never parses one (an enum's label, `time`,
 * `uuid`, `xml`); a range and a row value take their kinds from their oids or their
 * descriptors (src/postgres-live.ts). pgvector's `vector` and `halfvec`, and an
 * `hstore`, are extensions' types, named by their names as every created type is.
 */
const SQL_KINDS: Readonly<Record<string, ScalarKind>> = {
  bool: "bool",
  int2: "int",
  int4: "int",
  oid: "int",
  float4: "float",
  float8: "float",
  int8: "int8",
  numeric: "decimal",
  money: "money",
  date: "date",
  timestamp: "timestamp",
  timestamptz: "timestamptz",
  interval: "interval",
  json: "json",
  jsonb: "json",
  bytea: "bytes",
  vector: "vector",
  halfvec: "vector",
  hstore: "hstore",
  point: "point",
  line: "line",
  lseg: "lseg",
  box: "box",
  path: "path",
  polygon: "polygon",
  circle: "circle",
};

/**
 * The kind of a Postgres type by its catalog name, which the run time decodes an array's elements
 * by where a driver names their type (src/postgres-live.ts): every type not named above is its text.
 */
export function scalarKind(name: string): Kind {
  return SQL_KINDS[name] ?? "text";
}

/** Whether a SQLite declared type names a 64-bit integer: `BIGINT`, `INT8` or `UNSIGNED BIG INT`, a size after it ignored (engine/sqlite `is_int8_declared`). */
function sqliteWide(declared: string): boolean {
  const base = declared.split("(")[0]!.trim().toLowerCase().split(/\s+/).join(" ");
  return base === "bigint" || base === "int8" || base === "unsigned big int";
}

/** SQLite's affinity of a declared type, by its five rules (engine/sqlite `affinity`). */
function sqliteAffinity(declared: string): "integer" | "text" | "blob" | "real" | "numeric" {
  const d = declared.toUpperCase();
  if (d.includes("INT")) return "integer";
  if (d.includes("CHAR") || d.includes("CLOB") || d.includes("TEXT")) return "text";
  if (d.includes("BLOB") || d === "") return "blob";
  if (d.includes("REAL") || d.includes("FLOA") || d.includes("DOUB")) return "real";
  return "numeric";
}

/**
 * The kind of a SQLite value the engine traced to a column's declared type, by that type's name:
 * a BOOLEAN's a truth value, an integer's a number or, declared 64 bits wide, a BigInt, and a
 * NUMERIC's whichever storage class the row stored. A client reads SQLite's declared type, which
 * the store does not enforce, and refuses a value it does not admit (src/drivers-sqlite.ts).
 */
function sqliteDeclaredKind(declared: string): Kind {
  const d = declared.trim();
  if (/^bool(ean)?$/i.test(d)) return "bool";
  switch (sqliteAffinity(d)) {
    case "integer": return sqliteWide(d) ? "int8" : "int";
    case "real": return "float";
    case "text": return "text";
    case "blob": return "bytes";
    case "numeric": return "int|float|text";
  }
}

/** Postgres's built-in geometric types, which the type descriptor structures as records (`lseg` and `polygon` as arrays of points) and names with no schema, as it names every built-in type. */
const GEOMETRIC: ReadonlySet<string> = new Set<Geometric>(["point", "line", "lseg", "box", "path", "polygon", "circle"]);
/** The geometric type a descriptor is, by its whole name: a created type of the same name is named with its schema. */
export const geometric = (t: EngineType): Geometric | undefined => ("label" in t && t.label !== undefined && GEOMETRIC.has(t.label) ? (t.label as Geometric) : undefined);

/**
 * A Postgres row value's kind: `(…)`, each field `[name, kind]`, and an array field's delimiter third
 * where it is not a comma, after the type's name, its label, where it has one (`"public.users"`).
 */
export const isRowKind = (kind: Kind): boolean => kind.startsWith("(");
const rowFieldsCache = new Map<Kind, { label: string | undefined; fields: Columns }>();
const parsedRow = (kind: Kind) => {
  let row = rowFieldsCache.get(kind);
  if (row === undefined) {
    const entries = JSON.parse(`[${kind.slice(1, -1)}]`) as (string | Columns[number])[];
    rowFieldsCache.set(kind, (row = typeof entries[0] === "string" ? { label: entries[0], fields: entries.slice(1) as Columns } : { label: undefined, fields: entries as Columns }));
  }
  return row;
};
/** The fields a row value's kind lists, in order. */
export const rowFields = (kind: Kind): Columns => parsedRow(kind).fields;
/** The name of a row value's type, as its kind carries it: `public.users`, or `record` for a row the statement builds. */
export const rowLabel = (kind: Kind): string | undefined => parsedRow(kind).label;
/** A row value's kind of `fields`, under `label`. */
export const rowKind = (label: string | undefined, fields: readonly (readonly [string, Kind, (string | undefined)?])[]): Kind =>
  `(${[...(label === undefined ? [] : [JSON.stringify(label)]), ...fields.map(([name, kind, delim]) => JSON.stringify(delim === undefined ? [name, kind] : [name, kind, delim]))].join(",")})`;

/** What separates the elements of an array of `element` in Postgres's text: its type's `typdelim`, `;` for a box and `:` for PostGIS's types. */
export function delimiterOf(element: EngineType): string | undefined {
  if (geometric(element) === "box") return ";";
  return element.kind === "geometry" && (bareName(element) === "geometry" || bareName(element) === "geography") ? ":" : undefined;
}

/** Kinds that may each be the value's, one `a|b` kind: a BigInt absorbs a narrower integer, a BigInt either way, where no float shares the column. */
function either(kinds: Kind[]): Kind {
  const parts = [...new Set(kinds.flatMap((k) => k.split("|")))];
  const wide = parts.includes("int8") && !parts.includes("float") ? parts.filter((k) => k !== "int") : parts;
  return wide.join("|");
}

/** Whether an integer type holds more than 32 bits, as one of no stated width may; SQLite's by the name it is declared with. */
export const wideInteger = (t: EngineType, dialect: Dialect): boolean => (dialect === "sqlite" ? sqliteWide(bareName(t)) : ((t as { bits?: number }).bits ?? Infinity) > 32);

/**
 * The kind of a value of the engine's type `t`, standing in a result row (not inside a JSON
 * document): its one representation (the table above). An integer is a number up to 32 bits and a
 * BigInt past them, a time of day, an enum's label, a range and every type the run time does not
 * convert the server's text, and a structured type a driver hands over as text (a Postgres row
 * value, a bit string, an `inet`) that text. A name decides where the type is a client's
 * convention: MySQL's `tinyint(1)` and a SQLite column declared BOOLEAN are truth values, a SQLite
 * column declared BIGINT a BigInt, and pgvector's vectors and an hstore their own kinds.
 */
export function columnKind(t: EngineType, dialect: Dialect): Kind {
  const name = bareName(t);
  switch (t.kind) {
    case "boolean":
      return "bool";
    case "integer":
      return dialect === "mysql" && name === "tinyint(1)" ? "bool" : wideInteger(t, dialect) ? "int8" : "int";
    case "float":
      return "float";
    case "decimal":
      return "decimal";
    case "bytes":
      return dialect === "postgres" && (name === "macaddr" || name === "macaddr8") ? "text" : "bytes";
    case "array": {
      // A MySQL SET is a Set of its members; a distinct array elsewhere is its text.
      if (isMysqlSet(t)) return dialect === "mysql" ? "set" : "text";
      if (dialect === "postgres") {
        if (name === "vector" || name === "halfvec") return "vector";
        if (name === "bit" || name === "varbit" || name === "sparsevec") return "text";
        const shape = geometric(t);
        if (shape !== undefined) return shape;
        // An array of row values whose fields are not known is the text Postgres prints.
        const element = t.element.type;
        if (element.kind === "opaque" && bareName(element) === "record") return "text";
        // An array of whole arrays holds each as its own; one whose elements' elements another
        // delimiter separates (a domain over `box[]`) is the text Postgres prints.
        if (holdsWholeArrays(t)) {
          const inner = columnKind(element, dialect);
          return inner.endsWith("[]") && element.kind === "array" && delimiterOf(element.element.type) === undefined ? `{${inner}}[]` : "text";
        }
      }
      if (dialect === "mysql" && name === "bit") return t.size?.exact === 1 ? "bool" : "bytes";
      return `${columnKind(t.element.type, dialect)}[]`;
    }
    case "json":
    case "json_encoded":
      return "json";
    case "date":
      return "date";
    case "datetime":
      return "timestamp";
    case "instant":
      // A MySQL TIMESTAMP reaches the client as the session's wall-clock time.
      return dialect === "mysql" ? "timestamp" : "timestamptz";
    case "duration":
      // MySQL's TIME is its text.
      return dialect === "mysql" ? "text" : "interval";
    case "map":
      return dialect === "postgres" && name === "hstore" ? "hstore" : "unknown";
    case "union":
      // SQLite: what a declared column stores, or a number SQLite computes as an INTEGER or a REAL.
      if (dialect === "sqlite" && "label" in t && t.label !== undefined) return sqliteDeclaredKind(t.label);
      if (dialect === "postgres" && (name === "inet" || name === "cidr")) return "text";
      return either(t.members.map((m) => columnKind(m, dialect)));
    case "tagged_union":
      return "unknown";
    case "struct": {
      if (dialect !== "postgres") return "unknown";
      // A Postgres row value is an object of its fields, each decoded from its text as a column of
      // its type is.
      const shape = geometric(t);
      if (shape !== undefined) return shape;
      // Its type's name, by which the run time reads the order of its fields in the live database (src/postgres-live.ts, `liveRowKind`).
      return rowKind("label" in t ? t.label : undefined, namedFields(t).map((f) => {
        const kind = columnKind(f.type, dialect);
        const delim = f.type.kind === "array" && kind.endsWith("[]") ? delimiterOf(f.type.element.type) : undefined;
        return [f.name, kind, delim] as const;
      }));
    }
    case "string":
      return "text";
    // One of a few values of its type: a MySQL ENUM of known labels holds one of them or `''`,
    // which the run time refuses, and any other is its type's.
    case "literal":
      return columnKind(asList(t), dialect);
    case "enum":
      return dialect === "mysql" && name === "enum" && t.type.kind === "string" && !t.values.some((v) => v.value === "") ? "enum" : columnKind(t.type, dialect);
    case "range":
    case "multirange":
      // A Postgres range is an object of its bounds, each decoded from its text as its subtype is.
      return dialect === "postgres" ? `${t.kind}:${columnKind(t.subtype, dialect)}` : "text";
    case "geometry":
      // A MySQL GEOMETRY is its bytes, which `.run()` asks each driver for.
      return dialect === "postgres" ? "text" : dialect === "mysql" ? "geometry" : "unknown";
    case "opaque":
      // A Postgres `money` is a decimal, written in the session's locale.
      if (dialect === "postgres" && name === "money") return "money";
      return dialect === "postgres" ? "text" : "unknown";
    case "unknown":
    case "tuple":
    case "table":
    case "intersection":
    case "null":
    case "never":
      return "unknown";
    default:
      return "text";
  }
}

/** Each parameter with its kind beside its type (`columnKind`), as a build step writes it, for a query defined by hand. */
export function withKinds<I extends Readonly<Record<string, { readonly type: EngineType; readonly kind?: Kind }>>>(inputs: I | undefined, dialect: Dialect): I | undefined {
  if (inputs === undefined) return undefined;
  return Object.fromEntries(Object.entries(inputs).map(([name, input]) => [name, input.kind === undefined ? { ...input, kind: columnKind(input.type, dialect) } : input])) as unknown as I;
}

/** The TypeScript type of a scalar kind, `a|b` as the union of both; `unknown` where any part is. */
export function kindType(kind: Kind): string {
  const parts = kind.split("|").map((k) => TS_TYPE[k as ScalarKind] ?? "unknown");
  return parts.includes("unknown") ? "unknown" : [...new Set(parts)].join(" | ");
}

// ---------------------------------------------------------------------------------------------
// The value of each kind from the server's text, as every Postgres driver but Bun.sql hands it
// over (pg, pg-promise, Neon, PGlite, and postgres.js through `.raw()`), at the server's default
// DateStyle (ISO), IntervalStyle and bytea_output, which the drivers' own parsers read too. A date
// or a timestamp written under another DateStyle is refused (`isoStyle`).

/** A value from its text, read as a column's reader reads one (src/statement.ts, `Read`); `holder`, the array or the row value it is to stand in, at `key`, which a document that is a number keeps its text by (`exactJson`). */
export type Decoder = (text: string, name?: string, exact?: boolean, holder?: object, key?: string | number) => unknown;

const identity: Decoder = (x) => x;
/** A number from its text, and a text that writes none, or an integer a number would round, as it is. */
const number: Decoder = (x) => {
  const n = +x;
  return (n === n || x === "NaN") && x !== "" && (Math.abs(n) <= Number.MAX_SAFE_INTEGER || !/^-?\d+$/.test(x)) ? n : x;
};

/**
 * A date's or timestamp's text with its year as `isoYear` writes it: Postgres writes a year past
 * 9999 with more digits (`12345-01-01`) and one before 1 AD in its own form (`0002-06-01 BC`), which
 * `Temporal.PlainDate.from` refuses, so `12345-01-01` is `+012345-01-01` and `0002-06-01 BC` is
 * `-000001-06-01`. A four-digit year after 1 BC, `infinity` and `-infinity` are left as they are.
 */
function isoDate(x: string): string {
  const dash = x.indexOf("-");
  const bc = x.endsWith(" BC");
  if (dash < 4 || (dash === 4 && !bc)) return x;
  const digits = x.slice(0, dash);
  if (!/^\d+$/.test(digits)) return x;
  return isoYear(bc ? 1 - +digits : +digits) + x.slice(dash, bc ? -3 : undefined);
}

/**
 * A date's, a timestamp's or a timestamptz's text, where it is ISO's: the year first, of four
 * digits or more, or an infinity. Under another DateStyle the server writes `04/03/2026`,
 * `04.03.2026` or `Wed Mar 04 10:00:00 2026`, which reads as another day or as none, so it is
 * refused rather than returned as the type's string.
 */
function isoStyle(x: string): string {
  if ((x.length >= 4 && digits(x, 0, 4)) || x === "infinity" || x === "-infinity") return x;
  throw new DecodeError(`The database wrote a date or a time as ${JSON.stringify(x)}, which is not ISO 8601: the connection's DateStyle is another style, set on the session, the role or the database. Reylo reads the ISO style alone, so set it there (set datestyle = 'ISO').`);
}

/**
 * A Postgres `money`'s exact decimal text, from the text the server writes in the session's
 * lc_monetary: `$1,234.56` and `-$1,234.56` in the C locale and the ones that write it alike, as en_US does. Another locale
 * writes another symbol, separators and number of digits (`1.234,56 €`), which would read as
 * another amount, so it is refused, as Prisma's Postgres driver refuses it.
 */
export function money(x: string): string {
  const m = /^(-?)\$((?:\d{1,3})(?:,\d{3})*)(\.\d+)?$/.exec(x);
  if (m !== null) return `${m[1]}${m[2]!.replaceAll(",", "")}${m[3] ?? ""}`;
  throw new DecodeError(`The database wrote a money value as ${JSON.stringify(x)}, which is not the C locale's form ($1,234.56): the connection's lc_monetary names another locale, set on the session, the role or the database. Reylo reads the C locale's alone, so set it there (set lc_monetary = 'C'), or cast the column to numeric in the statement.`);
}

/** Whether a text is of a year of four digits, `2026-10-…`, and ends in a digit, as one BC doesn't: nearly every date is. */
const plainYear = (x: string): boolean => x.charCodeAt(4) === 45 && x.charCodeAt(7) === 45 && digits(x, 0, 4) && isDigit(x, x.length - 1);

/** `2026-10-20` as it is; `0002-06-01 BC` → `-000001-06-01` and `12345-01-01` → `+012345-01-01` (`isoDate`). */
const date: Decoder = (x) => (x.length === 10 && plainYear(x) ? x : isoDate(isoStyle(x)));

/** `2026-10-20 10:00:00.5` → `2026-10-20T10:00:00.500000`, its year as a date's (`isoDate`) and its fraction six digits (`sixDigits`); `infinity` as written. */
const timestamp: Decoder = (x) => {
  // The server's usual text, of 19 characters or a fraction past them.
  if (x.length >= 19 && x.length <= 26 && plainYear(x) && (x.length === 19 || (x.charCodeAt(19) === 46 && digits(x, 20, x.length)))) {
    const t = x.charCodeAt(10) === 84 ? x : `${x.slice(0, 10)}T${x.slice(11)}`;
    return x.length === 26 ? t : x.length === 19 ? `${t}.000000` : t.padEnd(26, "0");
  }
  return sixDigits(isoDate(isoStyle(x).replace(/ (?=\d\d:)/, "T")));
};

/**
 * A Postgres `timestamp`'s ISO 8601 text with a fraction of six digits, the microseconds Postgres
 * keeps, where the server writes as many as the value needs: so two of them sort as strings in the
 * order of their times. Any other text as it is.
 */
export function sixDigits(x: string): string {
  const m = /^(.*T\d\d:\d\d:\d\d)(?:\.(\d{1,6}))?$/.exec(x);
  return m === null ? x : `${m[1]}.${(m[2] ?? "").padEnd(6, "0")}`;
}

/** A fraction of a second as the server wrote it (`.5`, or none), as six digits (`.500000`). */
const micros = (fraction: string) => (fraction === "" ? ".000000" : fraction.padEnd(7, "0"));

// timestamptz in DateStyle ISO: `2026-10-20 03:03:00.123456-07`, offsets with seconds before
// standard time (`-07:52:58`), of three digits of hours under a POSIX zone (`XXX-100` writes
// `+100`), years past 9999, ` BC`. `new Date(text)`, which postgres.js and
// PGlite use, returns Invalid Date for the last three and reads year 0001 as 2001
// (wiki/driver-decoding/spike/postgres.md); and a Date holds milliseconds, not the server's
// microseconds. So Reylo moves the wall-clock time to UTC itself, in whole seconds on a day count,
// and keeps the fraction as the server wrote it.
const TSTZ = /^(\d{4,})-(\d\d)-(\d\d)[ T](\d\d):(\d\d):(\d\d)(\.\d{1,6})?([+-])(\d\d|1\d\d)(?::(\d\d))?(?::(\d\d))?( BC)?$/;

/** Days from 1970-01-01 to a date of the proleptic Gregorian calendar, year 0 being 1 BC (Howard Hinnant's days_from_civil). */
function daysFromCivil(y: number, m: number, d: number): number {
  y -= m <= 2 ? 1 : 0;
  const era = Math.floor(y / 400);
  const yoe = y - era * 400;
  const doy = Math.floor((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5) + d - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

/** The date `days` after 1970-01-01, the inverse of `daysFromCivil`. */
export function civilFromDays(days: number): [number, number, number] {
  const z = days + 719468;
  const era = Math.floor(z / 146097);
  const doe = z - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const m = mp + (mp < 10 ? 3 : -9);
  return [era * 400 + yoe + (m <= 2 ? 1 : 0), m, d];
}

const pad = (n: number, width = 2) => String(n).padStart(width, "0");

/**
 * An ISO 8601 year: four digits from 0000 (1 BC) to 9999, and the extended form, a sign and six
 * digits, outside them (`+010000`, `-000001` for 2 BC), as `Temporal` reads and writes it. A year
 * past 999999, which only a Postgres `date` reaches (up to 5874897), takes the digits it needs after
 * the sign (`+5874897`): ISO 8601 leaves the number of extended digits to the parties that exchange
 * them, Temporal holds no such date in any form, and a sign keeps the rule that every year outside
 * 0000–9999 has one, which `postgresYear` reads back.
 */
export const isoYear = (y: number) => (y >= 0 && y <= 9999 ? pad(y, 4) : `${y < 0 ? "-" : "+"}${pad(Math.abs(y), 6)}`);

/**
 * A date or time parameter's text as Postgres reads it, the inverse of `isoYear` for what `run`
 * returns (the round-trip rule): Postgres 18 refuses an ISO 8601 extended year (`+010000-01-01`,
 * "time zone displacement out of range") and the year 0000 ("date/time field value out of range"),
 * and reads `10000-01-01` and a year before 1 as its own ` BC` form, year 1 − n, so `-000001` is
 * `0002 … BC` and `0000` or `+000000` is `0001 … BC`. Any other text is left as it is.
 */
export function postgresYear(text: string): string {
  const m = /^([+-]\d{6,}|0000)(-.*)$/.exec(text);
  if (m === null || /\sbc$/i.test(text)) return text;
  const year = +m[1]!;
  return year > 0 ? `${pad(year, 4)}${m[2]}` : `${pad(1 - year, 4)}${m[2]} BC`;
}

/**
 * A timestamptz's text as the instant's ISO 8601 text in UTC: `2026-10-20 10:00:00.5+02` is
 * `2026-10-20T08:00:00.500000Z`, the fraction six digits where the server writes as many as the
 * value needs, so that two instants sort as strings in the order of their times. `Temporal.Instant.from`
 * reads it. `infinity` and `-infinity` stay those words.
 */
export function instant(x: string): string {
  // The server's usual text, `YYYY-MM-DD HH:MM:SS[.f]±HH[:MM[:SS]]` with a year from 1000 to 9999,
  // is read by position, every character checked, and moved to UTC in integer arithmetic: a
  // third of the pattern's cost. Any other text (BC, a year outside those, infinity) is the
  // pattern's, and so is an instant in UTC outside those years, so that both give the same text.
  const n = x.length;
  // Inside JSON, where a `T` parts the date and the time in every DateStyle, a session in UTC writes
  // the value but for its zone.
  if (n === 32 && x.charCodeAt(10) === 84 && x.charCodeAt(26) === 43 && x.charCodeAt(19) === 46 && x.charCodeAt(4) === 45 && x.charCodeAt(0) !== 48 && x.endsWith("+00:00")) return `${x.slice(0, 26)}Z`;
  if (n < 22 || !digits(x, 0, 4) || x.charCodeAt(0) === 48 || x.charCodeAt(4) !== 45 || !digits(x, 5, 7) || x.charCodeAt(7) !== 45 || !digits(x, 8, 10) || (x.charCodeAt(10) !== 32 && x.charCodeAt(10) !== 84)) return instantByPattern(x);
  if (!digits(x, 11, 13) || x.charCodeAt(13) !== 58 || !digits(x, 14, 16) || x.charCodeAt(16) !== 58 || !digits(x, 17, 19)) return instantByPattern(x);
  let i = 19;
  if (x.charCodeAt(19) === 46) {
    i = 20;
    while (i < n && i < 26 && isDigit(x, i)) i++;
    if (i === 20) return instantByPattern(x);
  }
  const sign = x.charCodeAt(i);
  if (sign !== 43 && sign !== 45) return instantByPattern(x);
  const zone = n - i - 1;
  if (!(zone === 2 || (zone === 5 && x.charCodeAt(i + 3) === 58) || (zone === 8 && x.charCodeAt(i + 3) === 58 && x.charCodeAt(i + 6) === 58))) return instantByPattern(x);
  if (!digits(x, i + 1, i + 3) || (zone >= 5 && !digits(x, i + 4, i + 6)) || (zone === 8 && !digits(x, i + 7, i + 9))) return instantByPattern(x);
  const fraction = i > 19 ? x.slice(19, i) : "";
  const offset = (sign === 45 ? -1 : 1) * (two(x, i + 1) * 3600 + (zone >= 5 ? two(x, i + 4) * 60 : 0) + (zone === 8 ? two(x, i + 7) : 0));
  const [hour, minute, second] = [two(x, 11), two(x, 14), two(x, 17)];
  const inDay = hour * 3600 + minute * 60 + second - offset;
  // An instant of the same day in UTC keeps its date, which every month has up to its 28th, and one a
  // whole number of hours from UTC its minutes and seconds.
  const [month, monthDay] = [two(x, 5), two(x, 8)];
  if (inDay >= 0 && inDay < 86400 && offset % 3600 === 0 && month > 0 && month <= 12 && monthDay > 0 && monthDay <= 28 && minute < 60 && second < 60) {
    const day = x.charCodeAt(10) === 84 ? x.slice(0, offset === 0 ? i : 11) : `${x.slice(0, 10)}T${offset === 0 ? x.slice(11, i) : ""}`;
    return `${day}${offset === 0 ? "" : `${TWO[hour - offset / 3600]}${x.slice(13, i)}`}${i === 26 ? "" : i === 19 ? ".000000" : "0".repeat(26 - i)}Z`;
  }
  const seconds = daysFromCivil(two(x, 0) * 100 + two(x, 2), two(x, 5), two(x, 8)) * 86400 + inDay;
  const days = Math.floor(seconds / 86400);
  const s = seconds - days * 86400;
  // `civilFromDays`, inline, without its array.
  const z = days + 719468;
  const era = Math.floor(z / 146097);
  const doe = z - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const d = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const mo = mp + (mp < 10 ? 3 : -9);
  const y = era * 400 + yoe + (mo <= 2 ? 1 : 0);
  if (y < 1000 || y > 9999) return instantByPattern(x);
  return `${y}-${TWO[mo]}-${TWO[d]}T${TWO[Math.floor(s / 3600)]}:${TWO[Math.floor(s / 60) % 60]}:${TWO[s % 60]}${micros(fraction)}Z`;
}

/** `00` to `99`, by number. */
const TWO = /* @__PURE__ */ Array.from({ length: 100 }, (_, i) => pad(i));
const isDigit = (x: string, i: number) => {
  const c = x.charCodeAt(i);
  return c >= 48 && c <= 57;
};
/** Whether every character of `x` from `start` to `end` is a digit. */
function digits(x: string, start: number, end: number): boolean {
  for (let i = start; i < end; i++) if (!isDigit(x, i)) return false;
  return true;
}
/** The two digits at `i` as a number. */
const two = (x: string, i: number) => (x.charCodeAt(i) - 48) * 10 + x.charCodeAt(i + 1) - 48;

/** `instant` by the pattern, for every text: BC, any year, infinity, and text that is not a timestamptz's, returned as it is where it is ISO's (`isoStyle`). */
function instantByPattern(x: string): string {
  const m = TSTZ.exec(x);
  if (m === null) return isoStyle(x);
  const year = m[12] === undefined ? +m[1]! : 1 - +m[1]!;
  const offset = (m[8] === "-" ? -1 : 1) * (+m[9]! * 3600 + (m[10] === undefined ? 0 : +m[10] * 60) + (m[11] === undefined ? 0 : +m[11]));
  const seconds = daysFromCivil(year, +m[2]!, +m[3]!) * 86400 + +m[4]! * 3600 + +m[5]! * 60 + +m[6]! - offset;
  const days = Math.floor(seconds / 86400);
  const s = seconds - days * 86400;
  const [y, mo, d] = civilFromDays(days);
  return `${isoYear(y)}-${pad(mo)}-${pad(d)}T${pad(Math.floor(s / 3600))}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}${micros(m[7] ?? "")}Z`;
}

// interval in IntervalStyle postgres: `1 year 2 mons 3 days 04:05:06.789`. Postgres keeps three
// parts, each signed on its own: months (written as years and months), days, and a time that may
// pass 24 hours; a part after a negative one carries `+` (`-1 days +01:00:00`).
const INTERVAL = /^(?:([+-]?\d+) years? ?)?(?:([+-]?\d+) mons? ?)?(?:([+-]?\d+) days? ?)?(?:([+-]?)(\d+):(\d\d):(\d\d)(?:\.(\d+))?)?$/;

/**
 * An interval's text as an ISO 8601 duration, which `Temporal.Duration.from` reads: `1 year 2 mons
 * 3 days 04:05:06.789` is `P1Y2M3DT4H5M6.789S` and zero is `PT0S`, as Postgres writes them in
 * IntervalStyle iso_8601, and a negative interval has one sign in front, `-1 days` being `-P1D`
 * (Postgres writes `P-1D`, which ISO 8601 and Temporal refuse). An interval whose parts differ in
 * sign has no ISO 8601 form, so it keeps Postgres's, each part signed on its own: `1 mon -1 days`
 * is `P1M-1D`, which Postgres reads back and Temporal refuses. `infinity` and `-infinity` stay
 * those words.
 */
export function duration(x: string): string {
  const m = INTERVAL.exec(x);
  if (m === null || x === "") return x;
  const time = m[4] === "-" ? -1 : 1;
  // Each designator Postgres writes, its magnitude and its sign; a zero is left out.
  const parts: [designator: string, magnitude: string, sign: number][] = [];
  for (const [designator, digits] of [["Y", m[1]], ["M", m[2]], ["D", m[3]]] as const) {
    if (digits !== undefined && +digits !== 0) parts.push([designator, String(Math.abs(+digits)), digits.startsWith("-") ? -1 : 1]);
  }
  const date = parts.length;
  if (+(m[5] ?? 0) !== 0) parts.push(["H", String(+m[5]!), time]);
  if (+(m[6] ?? 0) !== 0) parts.push(["M", String(+m[6]!), time]);
  const fraction = (m[8] ?? "").replace(/0+$/, "");
  if (+(m[7] ?? 0) !== 0 || fraction !== "") parts.push(["S", `${+(m[7] ?? 0)}${fraction && `.${fraction}`}`, time]);
  if (parts.length === 0) return "PT0S";
  const negative = parts.every(([, , sign]) => sign < 0);
  const write = ([designator, magnitude, sign]: [string, string, number]) => `${sign < 0 && !negative ? "-" : ""}${magnitude}${designator}`;
  const clock = parts.slice(date).map(write).join("");
  return `${negative ? "-" : ""}P${parts.slice(0, date).map(write).join("")}${clock && `T${clock}`}`;
}

/**
 * An interval parameter's text as Postgres reads it, the inverse of `duration` for a negative
 * interval (the round-trip rule): Postgres refuses a sign before the `P` (`-P1DT2H`, as `.run()`
 * returns it and Temporal writes it), and reads each part signed instead (`P-1DT-2H`). Any other
 * text is left as it is.
 */
export function postgresInterval(text: string): string {
  const m = /^\s*([+-])(P[^+-]*)$/i.exec(text);
  if (m === null) return text;
  return m[1] === "+" ? m[2]! : m[2]!.replace(/(\d+(?:[.,]\d+)?)([YMWDHS])/gi, "-$1$2");
}

/** The kinds of the columns' values a plan reads, each once. */
export function columnsOf(at: JsonNumbers): Kind[] {
  const kinds = new Set<Kind>();
  holdsLeaf(at, (at) => (isColumn(at) && kinds.add(at.column), false));
  return [...kinds];
}

type BufferClass = { from(data: string, encoding: string): Uint8Array; isBuffer(v: unknown): boolean };
const NodeBuffer = /* @__PURE__ */ (() => (globalThis as { Buffer?: BufferClass }).Buffer)();
// TextDecoder is a global in every runtime Reylo supports; it is typed here rather than through
// the DOM lib or Node's, which a project that type-checks Reylo's sources need not have.
const Utf8 = /* @__PURE__ */ (() => (globalThis as unknown as { TextDecoder: new (label?: string, options?: { ignoreBOM?: boolean }) => { decode(bytes: Uint8Array): string } }).TextDecoder)();
let utf8Decoder: { decode(bytes: Uint8Array): string } | undefined;

/** UTF-8 bytes as text: a Buffer's own toString where the bytes are one, and either way a leading U+FEFF is the value's, kept. */
export function utf8(bytes: Uint8Array): string {
  return NodeBuffer?.isBuffer(bytes) ? (bytes as Uint8Array & { toString(encoding: string): string }).toString("utf8") : (utf8Decoder ??= new Utf8("utf-8", { ignoreBOM: true })).decode(bytes);
}
const fromHex = (Uint8Array as unknown as { fromHex?: (hex: string) => Uint8Array }).fromHex;
const fromBase64 = (Uint8Array as unknown as { fromBase64?: (text: string) => Uint8Array }).fromBase64;

/** The bytes base64 text spells, or the ones UTF-8 text is, in the class the drivers give bytes in. */
export function bytesOf(text: string, encoding: "base64" | "utf8"): Uint8Array {
  if (NodeBuffer) return NodeBuffer.from(text, encoding);
  const g = globalThis as unknown as { TextEncoder: new () => { encode(text: string): Uint8Array }; atob(text: string): string };
  if (encoding === "utf8") return new g.TextEncoder().encode(text);
  return fromBase64 ? fromBase64(text) : Uint8Array.from(g.atob(text), (c) => c.charCodeAt(0));
}

/** bytea's text: hex (`\x0102ff`, the server's default) or the escape format (`bytea_output = escape`). */
export function bytea(x: string): Uint8Array {
  if (x.charCodeAt(0) === 92 && x.charCodeAt(1) === 120) {
    const hex = x.slice(2);
    if (NodeBuffer) return NodeBuffer.from(hex, "hex");
    if (fromHex) return fromHex(hex);
    const out = new Uint8Array(hex.length / 2);
    for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
    return out;
  }
  const out: number[] = [];
  for (let i = 0; i < x.length; i++) {
    if (x[i] !== "\\") out.push(x.charCodeAt(i));
    else if (x[i + 1] === "\\") out.push(92), i++;
    else out.push(parseInt(x.slice(i + 1, i + 4), 8)), (i += 3);
  }
  return Uint8Array.from(out);
}

/**
 * An hstore's text as an object of its keys: `"a"=>"1", "b c"=>NULL` is `{ a: "1", "b c": null }`.
 * The server quotes every key and value, escapes `"` and `\` with a backslash, writes a null value
 * as a bare NULL and separates the pairs with `, `. A key such as `__proto__` is a key like any other.
 */
export function hstore(x: string): Record<string, string | null> {
  const pairs: [string, string | null][] = [];
  const n = x.length;
  let i = 0;
  const quoted = (): string => {
    let s = "";
    let from = ++i;
    while (i < n && x[i] !== '"') {
      if (x[i] === "\\") (s += x.slice(from, i)), (from = ++i);
      i++;
    }
    s += x.slice(from, i++);
    return s;
  };
  while (i < n) {
    while (x[i] === " " || x[i] === ",") i++;
    if (i >= n || x[i] !== '"') break;
    const key = quoted();
    i += 2;
    if (x[i] === '"') pairs.push([key, quoted()]);
    else (pairs.push([key, null]), (i += 4));
  }
  return Object.fromEntries(pairs);
}

/**
 * An hstore, as `.run()` returns it, in the text its input reads: each key and value quoted, `"`
 * and `\` escaped, a null value a bare NULL. A key whose value is undefined is left out, as JSON
 * leaves it out.
 */
export function hstoreText(v: object, fail: (message: string) => never): string {
  // Only a plain object's own keys are its pairs: a Map, a Set or a class instance would be written
  // as an empty hstore, so anything else is refused, its constructor named.
  const proto = Object.getPrototypeOf(v);
  if (proto !== Object.prototype && proto !== null) {
    const name = Array.isArray(v) || v instanceof Date || ArrayBuffer.isView(v) ? undefined : (v.constructor as { name?: unknown } | undefined)?.name;
    return fail(`is an hstore, an object of its keys whose values are strings or null; got ${typeof name === "string" && name ? `a ${name}` : describe(v)}.`);
  }
  const quote = (s: string) => `"${s.replace(/[\\"]/g, "\\$&")}"`;
  const pairs: string[] = [];
  for (const [key, value] of Object.entries(v)) {
    if (value === undefined) continue;
    if (value !== null && typeof value !== "string") fail(`is an hstore, whose values are strings or null, and its key ${JSON.stringify(key)} holds ${describe(value)}.`);
    pairs.push(`${quote(key)}=>${value === null ? "NULL" : quote(value)}`);
  }
  return pairs.join(", ");
}

// Postgres's geometric types from their text (geo_ops.c): a point `(x,y)`, a line `{a,b,c}`, a
// segment `[(x1,y1),(x2,y2)]`, a box `(x1,y1),(x2,y2)` with its upper right corner first, a path
// `[…]` when open and `(…)` when closed, a polygon `(…)`, a circle `<(x,y),r>`; each number as
// float8 writes it (`1.5`, `-2`, `1e+300`, `Infinity`, `NaN`), which `+` reads.
type Point = { x: number; y: number };
const POINTS = /\(([^,()]+),([^,()]+)\)/g;
const points = (x: string): Point[] => Array.from(x.matchAll(POINTS), (m) => ({ x: +m[1]!, y: +m[2]! }));

/**
 * The text of each field of a Postgres row value, `(1,"a b",,"x""y")` (record_out), null where a
 * field is empty: a field is quoted when it holds a comma, a parenthesis, a quote, a backslash or
 * white space, or is empty, and a quote inside quotes is doubled; a backslash escapes the next
 * character anywhere. `count` is the row's number of fields, since one NULL field and none both
 * print `()`.
 */
export function parseRow(text: string, count: number, ends = ",)"): (string | null)[] {
  const out: (string | null)[] = [];
  let i = 1;
  for (let f = 0; f < count; f++) {
    if (f) i++;
    if (ends.includes(text[i]!)) {
      out.push(null);
      continue;
    }
    let s = "";
    let quoted = false;
    let from = i;
    while (i < text.length) {
      const c = text[i];
      if (c === "\\") {
        s += text.slice(from, i) + (text[i + 1] ?? "");
        from = i += 2;
      } else if (c === '"') {
        s += text.slice(from, i);
        if (quoted && text[i + 1] === '"') (s += '"'), (i += 2);
        else (quoted = !quoted), i++;
        from = i;
      } else if (!quoted && ends.includes(c!)) break;
      else i++;
    }
    out.push(s + text.slice(from, i));
  }
  return out;
}

// A Postgres range: `empty`, or its two bounds between `[` or `(` and `]` or `)`, each quoted as a
// row value's field is and absent where that end is unbounded (range_out); a multirange its ranges
// in braces, `{[1,3),[5,7)}`. As an object, a range is `{ empty: true }`, or its `lower` and `upper`
// bounds, each in its subtype's own form and left out where that end is unbounded, and `bounds`,
// the brackets Postgres writes around them, which its range constructors take (`int4range(1, 5,
// '[)')`): an unbounded end is always exclusive.
export const RANGE_BOUNDS = ["[)", "[]", "(]", "()"] as const;

/** A range's kind, `range:<subtype's kind>`, and a multirange's, `multirange:<subtype's kind>`. */
export const isRangeKind = (kind: Kind): boolean => kind.startsWith("range:");
export const isMultirangeKind = (kind: Kind): boolean => kind.startsWith("multirange:");
/** Whether one value of `kind` is itself a JavaScript array (a vector, a segment, a polygon, a multirange), so that an array of them is no deeper dimension. */
export const isArrayValued = (kind: Kind): boolean => kind === "vector" || kind === "lseg" || kind === "polygon" || isMultirangeKind(kind);

/**
 * Whether a JavaScript array standing where an element of `element` goes is a level of the array
 * around it rather than one element: the one rule `.run()` counts a Postgres array's dimensions by
 * and a parameter writes them by. A value of most types is no array, so an array there is a level.
 * One that is an array itself (`isArrayValued`) holds neither an array nor a null (a vector its
 * numbers, a segment and a polygon their points, a multirange its ranges), so an array holding
 * either, or a hole, is a level and any other is one value, `[]` an empty multirange. A JSON value may be any
 * array, so an array there is one JSON value.
 */
export function isLevel(element: Kind, a: readonly unknown[]): boolean {
  if (element === "json") return false;
  if (!isArrayValued(element)) return true;
  // A hole is an undefined too, which `some` would skip.
  for (let i = 0; i < a.length; i++) if (!(i in a) || a[i] === null || a[i] === undefined || Array.isArray(a[i])) return true;
  return false;
}
/** The kind of a whole array standing as an element, `int[]` of `{int[]}`; undefined for any other kind. */
export const wholeArrayKind = (kind: Kind): Kind | undefined => (kind.startsWith("{") && kind.endsWith("}") ? kind.slice(1, -1) : undefined);

/**
 * The dimensions of each array of whole arrays, and of each whole array in it, as its text had them,
 * a `{` for each before its first element (after any bounds, `[0:1]=`), or as a driver's own arrays
 * of each element's text nest: its value alone can't tell its own levels from its elements'
 * (`[[null]]` is one level of an element `{NULL}`, or two of NULL elements), which
 * `withinDimensions` reads here.
 */
const wholeDepths = new WeakMap<unknown[], number>();
function recordDepth(text: string, v: unknown): unknown {
  if (Array.isArray(v)) wholeDepths.set(v, /^(?:\[[^=]*=)?(\{*)/.exec(text)![1]!.length);
  return v;
}
const subtypeKind = (kind: Kind): Kind => kind.slice(kind.indexOf(":") + 1);

/** A range from its text, each bound by `bound`. */
function parseRange(text: string, bound: Decoder): Record<string, unknown> {
  if (text === "empty") return { empty: true };
  const [lower, upper] = parseRow(text, 2, ",)]");
  const range: Record<string, unknown> = {};
  if (lower !== null && lower !== undefined) range.lower = bound(lower);
  if (upper !== null && upper !== undefined) range.upper = bound(upper);
  range.bounds = text[0]! + text[text.length - 1]!;
  return range;
}

/** Each range's text in a multirange's, `{[1,3),[5,7)}`: a range ends at the first `]` or `)` outside quotes. */
function multirangeParts(text: string): string[] {
  const parts: string[] = [];
  let i = 1;
  while (i < text.length && text[i] !== "}") {
    const from = i;
    let quoted = false;
    for (i++; i < text.length; i++) {
      const c = text[i];
      if (c === "\\") i++;
      else if (c === '"') quoted = !quoted;
      else if (!quoted && (c === "]" || c === ")")) break;
    }
    parts.push(text.slice(from, ++i));
    if (text[i] === ",") i++;
  }
  return parts;
}

const COMMA = 44;
const RIGHT_PAREN = 41;
const RIGHT_BRACE = 125;
const LEFT_BRACE = 123;
const BACKSLASH = 92;
const QUOTE = 34;
const LETTER_N = 78;

const rowDecoders = [/* @__PURE__ */ new Map<Kind, Decoder>(), /* @__PURE__ */ new Map<Kind, Decoder>()] as const;
/** A row value of `kind` from its text, as an object of its fields, each from its text as a column of its kind; `exact`, whether JSON among them is read with its numbers' texts. */
function rowDecoder(kind: Kind, exact: boolean): Decoder {
  const known = rowDecoders[exact ? 1 : 0];
  let d = known.get(kind);
  if (d !== undefined) return d;
  const fields = rowFields(kind);
  const count = fields.length;
  const names = fields.map(([name]) => name);
  const decoders = fields.map(([, k, delim]) => textDecoder(k, delim, exact));
  const plainNames = !names.includes("__proto__");
  // One pass over the text, as record_out writes it (parseRow): each field's text is cut where it stands, and copied piece by piece only where it holds an escape.
  d = (x) => {
    const row: Record<string, unknown> = {};
    const n = x.length;
    let i = 1;
    for (let f = 0; f < count; f++) {
      let c = x.charCodeAt(i);
      let v: unknown = null;
      if (c === COMMA || c === RIGHT_PAREN || i >= n) i++;
      else {
        let from = i;
        let text = "";
        let quoted = false;
        for (; i < n; i++) {
          c = x.charCodeAt(i);
          if (c === BACKSLASH) {
            text += x.slice(from, i) + (x[i + 1] ?? "");
            from = ++i + 1;
          } else if (c === QUOTE) {
            text += x.slice(from, i);
            if (quoted && x.charCodeAt(i + 1) === QUOTE) text += '"', i++;
            else quoted = !quoted;
            from = i + 1;
          } else if (!quoted && (c === COMMA || c === RIGHT_PAREN)) break;
        }
        v = decoders[f]!(text === "" ? x.slice(from, i) : text + x.slice(from, i), undefined, undefined, row, names[f]!);
        i++;
      }
      if (plainNames) row[names[f]!] = v;
      else setKey(row, names[f]!, v);
    }
    return row;
  };
  known.set(kind, d);
  return d;
}

/** `row[name] = v`, a field named `__proto__` among them, which an assignment would take for the object's prototype. */
function setKey(row: Record<string, unknown>, name: string, v: unknown): void {
  if (name === "__proto__") Object.defineProperty(row, name, { value: v, enumerable: true, writable: true, configurable: true });
  else row[name] = v;
}

// The text Postgres's input functions read, for a value Reylo writes as text itself: a row value,
// a geometric type and a range, from the object `.run()` returns for them.

/** A number as float8's input reads it: `Infinity`, `-Infinity` and `NaN` as JavaScript writes them, and -0 with its sign. */
const floatText = (n: number): string => (Object.is(n, -0) ? "-0" : String(n));
/** A vector's finite floats as the text pgvector's input and a MySQL VECTOR's `to_vector` read: JSON's, but -0 as `-0`, whose sign JSON.stringify drops and both keep. */
export const vectorText = (v: readonly number[]): string => (v.some((n) => Object.is(n, -0)) ? `[${v.map(floatText).join(",")}]` : JSON.stringify(v));
const isObject = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === "object" && !Array.isArray(v) && !(v instanceof Uint8Array);
/** Whether `v` is an object of exactly the keys `keys`. */
const hasKeys = (v: unknown, keys: readonly string[]): v is Record<string, unknown> => isObject(v) && Object.keys(v).length === keys.length && keys.every((k) => k in v);

/** A geometric type's text from its object, or undefined where `v` is not one. */
function geometricText(shape: Geometric, v: unknown): string | undefined {
  const num = (n: unknown) => (typeof n === "number" ? floatText(n) : undefined);
  const pt = (p: unknown) => {
    if (!hasKeys(p, ["x", "y"])) return undefined;
    const x = num(p.x);
    const y = num(p.y);
    return x === undefined || y === undefined ? undefined : `(${x},${y})`;
  };
  const pts = (a: unknown, count?: number) => {
    if (!Array.isArray(a) || !a.length || (count !== undefined && a.length !== count)) return undefined;
    const each = a.map(pt);
    return each.includes(undefined) ? undefined : each.join(",");
  };
  const all = (...parts: (string | undefined)[]) => (parts.includes(undefined) ? undefined : parts.join(","));
  switch (shape) {
    case "point":
      return pt(v);
    case "line": {
      if (!hasKeys(v, ["a", "b", "c"])) return undefined;
      const abc = all(num(v.a), num(v.b), num(v.c));
      return abc === undefined ? undefined : `{${abc}}`;
    }
    case "lseg": {
      const ends = pts(v, 2);
      return ends === undefined ? undefined : `[${ends}]`;
    }
    case "box":
      return hasKeys(v, ["high", "low"]) ? all(pt(v.high), pt(v.low)) : undefined;
    case "path": {
      if (!hasKeys(v, ["closed", "points"]) || typeof v.closed !== "boolean") return undefined;
      const each = pts(v.points);
      return each === undefined ? undefined : v.closed ? `(${each})` : `[${each}]`;
    }
    case "polygon": {
      const each = pts(v);
      return each === undefined ? undefined : `(${each})`;
    }
    case "circle": {
      if (!hasKeys(v, ["center", "radius"])) return undefined;
      const parts = all(pt(v.center), num(v.radius));
      return parts === undefined ? undefined : `<${parts}>`;
    }
  }
}

/** A range's text from its object: `empty`, or its bounds, each quoted, an unbounded end empty. */
function rangeText(t: Extract<EngineType, { kind: "range" | "multirange" }>, v: unknown, fail: (message: string) => never): string {
  const what = `${bareName(t) || "a range"}, { empty: true } or { lower, upper, bounds } (each bound left out where that end is unbounded, bounds one of ${RANGE_BOUNDS.map((b) => JSON.stringify(b)).join(", ")})`;
  if (!isObject(v)) return fail(`${what}; got ${describe(v)}.`);
  const keys = Object.keys(v).filter((k) => v[k] !== undefined);
  if (keys.length === 1 && v.empty === true) return "empty";
  if (keys.some((k) => k !== "lower" && k !== "upper" && k !== "bounds")) return fail(`${what}; got { ${keys.join(", ")} }.`);
  // Bounds left out are `[)`, as Postgres's range constructors take them.
  const bounds = v.bounds ?? "[)";
  if (!(RANGE_BOUNDS as readonly unknown[]).includes(bounds)) return fail(`${what}; got bounds ${describe(bounds)}.`);
  const bound = (key: "lower" | "upper") => (v[key] === undefined ? "" : v[key] === null ? fail(`${what}, whose ${key} is a bound, never null; leave it out for an unbounded end.`) : quoted(postgresLiteral(t.subtype, v[key], (message) => fail(`${what}, whose ${key} is ${message}`))));
  return `${(bounds as string)[0]}${bound("lower")},${bound("upper")}${(bounds as string)[1]}`;
}

/** A value inside an array's or a row value's text: quoted, with each quote and backslash escaped. */
const quoted = (text: string) => `"${text.replace(/["\\]/g, "\\$&")}"`;

/**
 * A value of the Postgres type `t` as the text its input function reads: a row value from an
 * object of its fields, a geometric type from its object, and each part of either as a parameter
 * of its type takes it (binary data as `\x` and its hex, a date or a timestamp with its year as
 * Postgres writes it, an interval from its ISO 8601 text, JSON from its value). `fail` says why
 * `v` is not such a value, after "is".
 */
export function postgresLiteral(t: EngineType, v: unknown, fail: (message: string) => never): string {
  if (t.kind === "never") return fail(`never, which holds no value; got ${describe(v)}.`);
  const shape = geometric(t);
  if (shape !== undefined) return geometricText(shape, v) ?? fail(`a ${shape}, ${TS_TYPE[shape]}; got ${describe(v)}.`);
  const kind = columnKind(t, "postgres");
  if (t.kind === "struct" && isRowKind(kind)) {
    const name = t.label ?? "a row value";
    const fields = namedFields(t);
    if (!isObject(v)) return fail(`${name}, an object of its fields (${fields.map((f) => f.name).join(", ")}); got ${describe(v)}.`);
    const names = new Set(fields.map((f) => f.name));
    const extra = Object.keys(v).find((key) => !names.has(key));
    if (extra !== undefined) fail(`${name}, which has no field ${JSON.stringify(extra)}; its fields are ${fields.map((f) => f.name).join(", ")}.`);
    // A field left out, or undefined, is NULL, as an empty field is in the text; a `never` field
    // admits neither null nor any value, and may be omitted only when optional.
    return `(${fields.map((f) => {
      const field = Object.prototype.hasOwnProperty.call(v, f.name) ? v[f.name] : undefined;
      if (field === undefined ? f.type.kind !== "never" || f.optional : field === null && f.type.kind !== "never") return "";
      return quoted(postgresLiteral(f.type, field, (message) => fail(`${name}, whose field ${JSON.stringify(f.name)} is ${message}`)));
    }).join(",")})`;
  }
  if (t.kind === "range") return rangeText(t, v, fail);
  if (t.kind === "multirange") {
    if (!Array.isArray(v)) return fail(`${bareName(t) || "a multirange"}, an array of ranges; got ${describe(v)}.`);
    return `{${v.map((r) => rangeText(t, r, fail)).join(",")}}`;
  }
  if (t.kind === "array" && kind.endsWith("[]")) {
    const element = t.element.type;
    const delim = delimiterOf(element) ?? ",";
    const never = element.kind === "never";
    const write = (a: unknown): string => {
      if (!Array.isArray(a)) return fail(`an array; got ${describe(a)}.`);
      return `{${a.map((e) => (!never && (e === null || e === undefined) ? "NULL" : !never && Array.isArray(e) && !holdsWholeArrays(t) && isLevel(columnKind(element, "postgres"), e) ? write(e) : quoted(postgresLiteral(element, e, fail)))).join(delim)}}`;
    };
    return write(v);
  }
  if (t.kind === "json") return writeJson(v, "postgres", fail) as string;
  if (kind === "hstore" && isObject(v)) return hstoreText(v, (message) => fail(message.replace(/^is /, "")));
  if (kind === "vector" && Array.isArray(v) && v.every((n) => typeof n === "number" && Number.isFinite(n))) return vectorText(v);
  if (v instanceof Uint8Array) {
    let hex = "\\x";
    for (const byte of v) hex += (byte < 16 ? "0" : "") + byte.toString(16);
    return hex;
  }
  switch (typeof v) {
    case "boolean":
      return v ? "t" : "f";
    case "number":
      return floatText(v);
    case "bigint":
      return String(v);
    case "string":
      // What a parameter of the type alone refuses (src/writers.ts), its parts do too.
      if (kind === "bytes") return fail(`binary data, so it takes a Uint8Array (a Buffer is one); got ${describe(v)}.`);
      if (kind === "timestamptz" && !zoned.test(v.trim())) return fail(`a timestamptz, an instant, so a string for it names its zone ("2026-10-12T19:06:48.282Z", "2026-10-12 19:06:48+09"); got ${JSON.stringify(v)}, which the server would read in the session's time zone.`);
      if (kind === "date" || kind === "timestamp" || kind === "timestamptz") return postgresYear(v);
      return kind === "interval" ? postgresInterval(v) : v;
  }
  return fail(`${bareName(t) || t.kind}; got ${describe(v)}.`);
}

/** A MySQL SET from its text, its members joined by commas (`a,c`), none for an empty one. */
const members = (x: string): Set<string> => new Set(x === "" ? [] : x.split(","));

/**
 * Postgres's readers of the kinds whose text is not the value itself, each its own export, so that a
 * module imports the ones its columns read (engine/cli/src/ts_pieces.rs). A migration can retype a
 * column after the build, and a wrong value would show nothing of it: so a text the type doesn't
 * write is returned as it is, or refused, and never read as another value.
 */
export const readBool: Decoder = (x) => x === "t" || x === "true" || (x !== "f" && x !== "false" && x);
export const readNumber: Decoder = number;
export const readInt8: Decoder = (x) => (/^-?\d+$/.test(x) ? BigInt(x) : x);
export const readDate: Decoder = date;
export const readTimestamp: Decoder = timestamp;
export const readTimestamptz: Decoder = instant;
export const readInterval: Decoder = duration;
/** A document from its text. `parsed` says the driver read it itself. */
export const readJson = (x: string, _?: string, parsed?: boolean): unknown => {
  if (parsed) return x;
  try {
    return JSON.parse(x);
  } catch {
    return x;
  }
};
export const readBytes: Decoder = bytea;
// pgvector prints the shortest text of each float, `[1,2.5,1e-07]`, which JSON reads exactly.
export const readVector: Decoder = (x) => (x[0] === "[" ? readJson(x) : x);
export const readSet: Decoder = (x) => members(x);

/** Every reader, by kind: a kind left out is read as its text. */
export const allReaders: Readonly<Partial<Record<Kind, Decoder>>> = /* @__PURE__ */ Object.freeze({ bool: readBool, int: readNumber, float: readNumber, int8: readInt8, date: readDate, timestamp: readTimestamp, timestamptz: readTimestamptz, interval: readInterval, json: readJson, bytes: readBytes, vector: readVector, set: readSet });

/** Postgres's rarer scalar types: the geometric types, hstore and money. */
type RareKind = Geometric | "hstore" | "money";
const RARE_DECODERS: Readonly<Record<RareKind, Decoder>> = {
  money,
  hstore,
  point: (x) => points(x)[0],
  line: (x) => {
    const [a, b, c] = x.slice(1, -1).split(",").map(Number);
    return { a, b, c };
  },
  lseg: points,
  box: (x) => {
    const [high, low] = points(x);
    return { high, low };
  },
  path: (x) => ({ closed: x[0] === "(", points: points(x) }),
  polygon: points,
  circle: (x) => ({ center: points(x)[0], radius: +x.slice(x.lastIndexOf(",") + 1, -1) }),
};
/** How each one's text starts; a money refuses any other itself. */
const RARE_STARTS: Readonly<Partial<Record<RareKind, RegExp>>> = { hstore: /^(?:"|$)/, point: /^\(/, line: /^\{/, lseg: /^\[/, box: /^\(/, path: /^[[(]/, polygon: /^\(/, circle: /^</ };

/**
 * Postgres's array output: `{a,"b,c",NULL,{d}}`, optionally after its bounds (`[0:1]={...}`).
 * An element is quoted when it holds the delimiter, a brace, a quote, a backslash or white space,
 * or is empty or the word NULL; inside quotes a backslash escapes the next character.
 */
export function parseArray(text: string, element: Decoder, delim = ","): unknown[] {
  const n = text.length;
  let i = text[0] === "[" ? text.indexOf("=") + 1 : 0;
  const level = (): unknown[] => {
    const out: unknown[] = [];
    i++;
    if (text[i] === "}") return i++, out;
    while (i < n) {
      if (text[i] === "{") out.push(level());
      else if (text[i] === '"') {
        let s = "";
        let from = ++i;
        while (i < n && text[i] !== '"') {
          if (text[i] === "\\") (s += text.slice(from, i)), (from = ++i);
          i++;
        }
        out.push(element(s + text.slice(from, i++), undefined, undefined, out, out.length));
      } else {
        const from = i;
        while (i < n && text[i] !== delim && text[i] !== "}") i++;
        const s = text.slice(from, i);
        out.push(s === "NULL" ? null : element(s, undefined, undefined, out, out.length));
      }
      if (text[i++] === "}") return out;
    }
    return out;
  };
  return level();
}

/**
 * A Postgres array held to the dimensions its kind declares, one per `[]`. Postgres lets an array
 * column hold any number of dimensions, whatever it declares (one `int4[]` column holds `{1,2}` and
 * `{{1,2},{3,4}}`), and Reylo types a column's value as one dimension, which nearly every array
 * column holds, so a value of more is refused, naming the column. An array the statement builds
 * of arrays (`array_agg` over an array column) is declared with a `[]` per level, and holds them.
 * Postgres's arrays are rectangular, so the depth of the first element at each level is every one's.
 * An element that is an array itself (a vector, a segment, a polygon, a multirange) is told from a
 * level as a parameter tells it (`isLevel`); a JSON element may be one at any depth, which its type
 * holds whatever the dimensions around it.
 * A whole array standing as an element (`{k}`) is held to its own kind's, and the array around it to
 * its own by the dimensions its text had (`recordDepth`). An array a row value's field holds is held
 * to the field's kind, in a column of rows or an array of them, and named by its field.
 */
export function withinDimensions(v: unknown, kind: Kind, column: string, path?: FieldPath, jsonOnly = false): unknown {
  if (!kind.endsWith("[]")) {
    // Of two fields of one name the row holds the last one's value, and its type shows that field.
    if (isRowKind(kind) && isObject(v)) for (const [name, inner] of lastOfEach(rowFields(kind))) if (jsonOnly ? holdsJsonArray(inner) : holdsArray(inner)) withinDimensions(v[name], inner, column, { fields: [...(path?.fields ?? []), name], inArray: path?.inArray ?? false }, jsonOnly);
    return v;
  }
  if (!Array.isArray(v)) return v;
  const element = elementKind(kind);
  const declared = (kind.length - element.length) / 2;
  const whole = wholeArrayKind(element);
  // Under allow_nested_arrays only an array of JSON is held to its dimensions: its type has no deeper form, since its value can't tell a level from a JSON array.
  const holds = !jsonOnly || element === "json";
  const rows = (level: unknown[]): void => {
    if (!holdsArray(element)) return;
    const inside: FieldPath = { fields: path?.fields ?? [], inArray: true };
    const each = (at: unknown[]): void => {
      for (const e of at) Array.isArray(e) ? each(e) : withinDimensions(e, element, column, inside, jsonOnly);
    };
    each(level);
  };
  // A whole array's own dimensions, from its text, whatever its elements are.
  const recorded = wholeDepths.get(v);
  if (recorded !== undefined && whole === undefined) {
    if (holds && recorded > declared) throw tooDeep(column, recorded, declared, path, element === "json");
    rows(v);
    return v;
  }
  if (element === "json") return v;
  if (whole !== undefined) {
    // An array of whole arrays: only its text told its own levels from its elements' (a driver's
    // own arrays are taken at the levels declared); each element is held to its own.
    const depth = recorded ?? declared;
    if (holds && depth > declared) throw tooDeep(column, depth, declared, path);
    const each = (level: unknown[], at: number): void => {
      for (const e of level) if (Array.isArray(e)) at > 1 ? each(e, at - 1) : withinDimensions(e, whole, column, path && { ...path, inArray: true }, jsonOnly);
    };
    // Under allow_nested_arrays the levels around them may be more than declared, which their text recorded.
    each(v, recorded ?? declared);
    return v;
  }
  let depth = 0;
  for (let level: unknown = v; Array.isArray(level) && (depth === 0 || isLevel(element, level)); level = level.find((e) => e !== null)) depth++;
  if (holds && depth > declared) throw tooDeep(column, depth, declared, path, element === "json");
  rows(v);
  return v;
}

const holdsJsonArrayCache = new Map<Kind, boolean>();
/** Whether a value of `kind` is an array of JSON or holds one in a row value's field: what `withinDimensions` holds to its dimensions under allow_nested_arrays too. */
export function holdsJsonArray(kind: Kind): boolean {
  // A whole array standing as an element (a domain's over jsonb[]) is one as its own kind is.
  const whole = wholeArrayKind(kind);
  if (whole !== undefined) return holdsJsonArray(whole);
  if (kind.endsWith("[]")) return elementKind(kind) === "json" || holdsJsonArray(elementKind(kind));
  if (!isRowKind(kind)) return false;
  let holds = holdsJsonArrayCache.get(kind);
  if (holds === undefined) holdsJsonArrayCache.set(kind, (holds = rowFields(kind).some(([, inner]) => holdsJsonArray(inner))));
  return holds;
}

/** The row value's fields that lead to an array, from the column, and whether an array of rows stands between, so that the field can't be read off the column alone. */
type FieldPath = { readonly fields: readonly string[]; readonly inArray: boolean };

const holdsArrayCache = new Map<Kind, boolean>();
/** Whether a value of `kind` is a Postgres array or holds one in a row value's field: what `withinDimensions` holds to its dimensions. */
export function holdsArray(kind: Kind): boolean {
  if (kind.endsWith("[]")) return true;
  if (!isRowKind(kind)) return false;
  let holds = holdsArrayCache.get(kind);
  if (holds === undefined) holdsArrayCache.set(kind, (holds = rowFields(kind).some(([, inner]) => holdsArray(inner))));
  return holds;
}

/** A name as SQL reads it whatever it is, a keyword (`current_date`) or mixed case included: quoted. */
const ident = (name: string) => `"${name.replace(/"/g, '""')}"`;

/** Why a Postgres array is refused: it holds `depth` dimensions, and its type `declared`; `path` names the row value's field that holds it. */
function tooDeep(column: string, depth: number, declared: number, path?: FieldPath, json = false): DecodeError {
  // allow_nested_arrays types no array of JSON at any depth, so for one it is no way out.
  const nesting = json ? "" : " allow_nested_arrays: true in .reylo.yaml to type it at any depth.";
  if (path !== undefined) {
    // The field read off the column, a column expression, is typed as JSON through to_jsonb, where the whole row's to_jsonb holds the field's array to its dimensions too. A field of a row inside an array can be read so only once that row is.
    const read = path.inArray ? (nesting ? ` Set${nesting}` : "") : ` Select to_jsonb((${ident(column)}).${path.fields.map(ident).join(".")}) to read that field as JSON${nesting ? `, or set${nesting}` : "."}`;
    return new DecodeError(`Column "${column}" holds, in its row value's field ${JSON.stringify(path.fields.join("."))}, an array of ${depth} dimensions, and its type has ${declared === 1 ? "one" : declared}: Reylo types a Postgres array with the dimensions its type declares, which Postgres doesn't enforce.${read}`);
  }
  // An array built of arrays is too deep only where an array column it collects is.
  return new DecodeError(
    declared === 1
      ? `Column "${column}" holds an array of ${depth} dimensions, and its type has one: Reylo types a Postgres array column with one dimension, which Postgres doesn't enforce. Select to_jsonb(${column}) to read it as JSON${nesting ? `, or set${nesting}` : "."}`
      : `Column "${column}" holds an array of ${depth} dimensions, and its type has ${declared}: an array column it collects holds more than one dimension, which Postgres doesn't enforce. Collect to_jsonb(<that column>) instead to read it as JSON.`,
  );
}

/**
 * The kind of an array's innermost elements, `int` for `int[][]`: Postgres's text of an array
 * nests its levels itself, so every element it spells is one of these.
 */
export function elementKind(kind: Kind): Kind {
  return kind.replace(/(?:\[\])+$/, "") as Kind;
}

/** The decoder of an array of row values: parseArray, in one pass over a flat array's text, which is nearly every array of rows. An element is quoted, a backslash escaping within it, unless it is `NULL` or a row with no character to quote. */
export function rowsDecoder(element: Decoder): Decoder {
  return (x) => {
    if (x.charCodeAt(0) !== LEFT_BRACE || x.charCodeAt(1) === LEFT_BRACE) return parseArray(x, element);
    const out: unknown[] = [];
    if (x.charCodeAt(1) === RIGHT_BRACE) return out;
    const n = x.length;
    let i = 1;
    while (i < n) {
      if (x.charCodeAt(i) === QUOTE) {
        let text = "";
        let from = ++i;
        for (; i < n; i++) {
          const c = x.charCodeAt(i);
          if (c === BACKSLASH) {
            text += x.slice(from, i);
            from = ++i;
          } else if (c === QUOTE) break;
        }
        out.push(element(text === "" ? x.slice(from, i) : text + x.slice(from, i)));
        i += 2;
      } else {
        const from = i;
        for (; i < n; i++) {
          const c = x.charCodeAt(i);
          if (c === COMMA || c === RIGHT_BRACE) break;
        }
        const s = x.slice(from, i++);
        out.push(s.charCodeAt(0) === LETTER_N && s === "NULL" ? null : element(s));
      }
    }
    return out;
  };
}

/**
 * The decoder of a Postgres value of `kind` from its text; `delim` is an array's (`;` for `box[]`);
 * `exact`, whether JSON is read with its numbers' texts (`exactJson`).
 */
export function textDecoder(kind: Kind, delim = ",", exact = false): Decoder {
  const whole = wholeArrayKind(kind);
  if (whole !== undefined) {
    const inner = textDecoder(whole, ",", exact);
    return (x) => recordDepth(x, inner(x));
  }
  if (kind.endsWith("[]")) {
    const element = textDecoder(elementKind(kind), delim, exact);
    const array: Decoder = isRowKind(elementKind(kind)) && delim === "," ? rowsDecoder(element) : (x) => parseArray(x, element, delim);
    // An array of whole arrays, or of JSON, which may be arrays themselves: only the text tells its levels from its elements'.
    const nests = wholeArrayKind(elementKind(kind)) !== undefined || elementKind(kind) === "json";
    return (x) => (!isArrayText(x) ? x : nests ? recordDepth(x, array(x)) : array(x));
  }
  if (isRareKind(kind)) return rareDecoder(kind, exact);
  if (exact && kind === "json") return (x, _, __, holder, key) => exactJson(x, holder, key);
  return allReaders[kind] ?? identity;
}

/** Whether a text can be an array's: `{…}`, optionally after its bounds (`[0:1]={…}`), and no JSON array or object. */
export const isArrayText = (x: string): boolean => (x[0] === "{" ? !/^\{"(?:[^"\\]|\\.)*":/.test(x) : x[0] === "[" && x.includes("]={"));

/** The text decoder of a kind of Postgres's rarer types (`isRareKind`): a text that starts as none of the type's does is returned as it is. */
export function rareDecoder(kind: Kind, exact = false): Decoder {
  const starts = isRowKind(kind) ? /^\(/ : isRangeKind(kind) ? /^(?:[[(]|empty$)/ : isMultirangeKind(kind) ? /^\{/ : RARE_STARTS[kind as RareKind];
  const bound = isRangeKind(kind) || isMultirangeKind(kind) ? textDecoder(subtypeKind(kind)) : identity;
  const decode: Decoder = isRowKind(kind) ? rowDecoder(kind, exact) : isRangeKind(kind) ? (x) => parseRange(x, bound) : isMultirangeKind(kind) ? (x) => multirangeParts(x).map((r) => parseRange(r, bound)) : RARE_DECODERS[kind as RareKind];
  return starts ? (x) => (starts.test(x) ? decode(x) : x) : decode;
}

// ---------------------------------------------------------------------------------------------
// Postgres's rarer types: row values, ranges and multiranges, the geometric types, hstore and money.

/** A kind of Postgres's rarer types, itself and not in an array's elements: a row value, a range, a multirange, a geometric type, an hstore or a money. */
export const isRareKind = (kind: Kind): boolean => isRowKind(kind) || isRangeKind(kind) || isMultirangeKind(kind) || RARE_KIND.test(kind);
const RARE_KIND = /^(?:point|line|lseg|box|path|polygon|circle|hstore|money)$/;

// ---------------------------------------------------------------------------------------------
// The value of each kind from whatever a driver decoded it to: for the drivers that take no
// decoder (Bun.sql; the SQLite drivers, whose JSON is text and whose truth values are integers),
// and for the rare value a driver decoded before Reylo could name its type. Each converts the
// forms a driver is measured to give (wiki/driver-decoding/spike/) and leaves a value already in
// Reylo's form as it is.

/** Why a value cannot be given its kind: Reylo's error, naming the column. */
export class DecodeError extends TypeError {
  get "~reylo"(): true {
    return true;
  }
}

/** Why a parameter's value cannot be bound: Reylo's error, naming the parameter. */
export class ParameterError extends TypeError {
  get "~reylo"(): true {
    return true;
  }
}

/**
 * A string for a `timestamptz` names its zone: without one the server reads it in the session's
 * TimeZone, which the driver or the server sets.
 */
export const zoned = /(?:\d:\d\d(?::\d\d(?:\.\d+)?)?(?:\s*(?:z|[+-]\d\d?(?::?\d\d){0,2})|\s+[a-z][\w/+-]*)|^-?infinity|^epoch|^now)(?:\s+bc)?$/i;

/** A value as a message about a parameter names it: its kind, or a short form of itself. */
export function describe(v: unknown): string {
  if (v === null) return "null";
  if (v instanceof Date) return "a Date";
  if (Array.isArray(v)) return "an array";
  if (v instanceof Uint8Array) return "binary data";
  if (typeof v === "bigint") return `${v}n`;
  if (typeof v === "string") return JSON.stringify(v.length > 60 ? `${v.slice(0, 57)}...` : v);
  if (typeof v === "object") return "an object";
  return String(v);
}

/** An integer as a number, refused where a number cannot hold it exactly. */
export function exactInteger(v: number | bigint, column: string): number {
  if (typeof v === "bigint") {
    // Exact: a BigInt past ±(2^53 - 1) converts to a number at least 2^53 in magnitude, since
    // rounding keeps the order and 2^53 is a number. Comparing BigInts instead took a five-column
    // row with a SQLite BIGINT, beside which better-sqlite3 reads every integer as a BigInt, from
    // 3.3 to 5.2 ms per 10,000 rows.
    const n = Number(v);
    if (n > Number.MAX_SAFE_INTEGER || n < -Number.MAX_SAFE_INTEGER) throw outOfRange(String(v), column);
    return n;
  }
  if (v > Number.MAX_SAFE_INTEGER || v < -Number.MAX_SAFE_INTEGER) throw outOfRange(String(v), column, true);
  return v;
}

function outOfRange(value: string, column: string, rounded = false): DecodeError {
  return new DecodeError(
    rounded
      ? `Column "${column}" holds an integer past ±(2^53 - 1), which the driver already rounded to ${value}: a number cannot hold it exactly, so Reylo refuses it rather than return a rounded value. Cast it to text in the statement (cast(${column} as text)) to read it exactly.`
      : `Column "${column}" holds ${value}, an integer past ±(2^53 - 1), which a number cannot hold exactly, so Reylo refuses it rather than return a rounded value. Cast it to text in the statement (cast(${column} as text)) to read it exactly.`,
  );
}

const INTEGER = /^[+-]?\d+$/;

/**
 * A 64-bit integer as a BigInt, from the driver's BigInt, its digits, or a number: a number past
 * ±(2^53 - 1) is one the driver already rounded, which no BigInt makes exact again, so it is
 * refused. Anything else (a SQLite REAL a column of INTEGER affinity kept) is left as it is.
 */
export function bigInteger(v: number | bigint | string, column: string): unknown {
  if (typeof v === "bigint") return v;
  if (typeof v === "string") return INTEGER.test(v) ? BigInt(v) : v;
  if (Number.isSafeInteger(v)) return BigInt(v);
  if (Number.isInteger(v)) throw new DecodeError(`Column "${column}" is a 64-bit integer, and the driver already rounded its value to ${v}, past ±(2^53 - 1): Reylo refuses it rather than return a BigInt of a rounded value.`);
  return v;
}

/**
 * A MySQL BIT's bytes, as `.run()` returns them, as the integer their bits make, the first byte
 * the most significant: a number below 2^53 and a BigInt from there, or undefined where it takes
 * more than `width` bits (a BIT holds 64 at most). MySQL reads an integer into a BIT alike wherever
 * it stands, and a string by where: an insert stores its bytes as the bits, and a comparison reads
 * the number its text spells, so the bytes bound as a string match no row.
 */
export function bitsInteger(bytes: Uint8Array, width = 64): number | bigint | undefined {
  let at = 0;
  while (at < bytes.length && bytes[at] === 0) at++;
  if (bytes.length - at > Math.ceil(width / 8)) return undefined;
  let n = BigInt(0);
  for (; at < bytes.length; at++) n = (n << BigInt(8)) | BigInt(bytes[at]!);
  if (n >> BigInt(width) !== BigInt(0)) return undefined;
  return n <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(n) : n;
}

/**
 * A truth value as a boolean: true, false, 1, 0, `1n`, `0n`, `t`, `f`, `true`, `false`, `1`, `0`,
 * and a BIT(1)'s one byte. MySQL and SQLite have no boolean type and store one as an integer (a
 * TINYINT(1), a BIT(1), a column SQLite declares BOOLEAN), which neither database holds to 0 and 1:
 * any other value is refused, naming the column, rather than read as true.
 */
export function truth(v: unknown, column: string): boolean {
  switch (typeof v) {
    case "boolean":
      return v;
    case "number":
      if (v === 0 || v === 1) return v === 1;
      break;
    case "bigint":
      if (v === BigInt(0) || v === BigInt(1)) return v === BigInt(1);
      break;
    case "string":
      if (v === "t" || v === "true" || v === "1") return true;
      if (v === "f" || v === "false" || v === "0") return false;
      break;
    case "object":
      if (v instanceof Uint8Array && v.length === 1 && v[0]! <= 1) return v[0] === 1;
      break;
  }
  const shown = v instanceof Uint8Array ? `the bytes 0x${Array.from(v, (b) => b.toString(16).padStart(2, "0")).join("")}` : typeof v === "string" ? JSON.stringify(v) : String(v);
  return refuseTruth(column, shown);
}

/** The error for a value of a boolean column that is not 0 or 1, `shown` as the message names it. */
export function refuseTruth(column: string, shown: string): never {
  throw new DecodeError(
    `Column "${column}" is a boolean, stored as 0 or 1, and holds ${shown}, which is neither: the database does not hold the column to 0 and 1, so Reylo refuses the value rather than guess its truth. Store 0 or 1 in it, or read the stored number with ${column} + 0 in the statement.`,
  );
}

const isBytes = (v: unknown): v is Uint8Array => v instanceof Uint8Array;

/**
 * A MySQL VECTOR's floats from its bytes, 32-bit and little-endian, which mariadb and PlanetScale
 * hand over as they are (mysql2 decodes them itself).
 */
export function float32s(bytes: Uint8Array, column: string): number[] {
  if (bytes.byteLength % 4 !== 0) throw new DecodeError(`Column "${column}" is a VECTOR, whose value is 4 bytes per 32-bit float, and holds ${bytes.byteLength} bytes.`);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return Array.from({ length: bytes.byteLength / 4 }, (_, i) => view.getFloat32(i * 4, true));
}

/** Binary data as a Uint8Array, from whatever a driver read: D1's BLOB is an array of numbers, mariadb's and Bun.sql's BIT(1) a truth value, and a string Postgres's text of it. */
export function toBytes(v: unknown): unknown {
  if (isBytes(v)) return v;
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  if (Array.isArray(v)) return Uint8Array.from(v as number[]);
  if (typeof v === "boolean") return Uint8Array.of(v ? 1 : 0);
  if (typeof v === "string") return bytea(v);
  return v;
}

