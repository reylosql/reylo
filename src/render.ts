// The engine's type model as TypeScript text. Reylo gives every value it returns its type itself,
// on every driver (src/values.ts): one representation per SQL type, so
// a column's type is its kind's, from the same table the run time decodes with. A JSON value is
// the JSON itself, which its JSON Schema describes: of a document a statement builds, the JSON the
// engine found its database writes there, but for a decimal (`format: decimal`), whose every digit
// the database writes and the run time reads, and which is the type a decimal column is. A `json`
// or `jsonb` value nothing constrains is any JSON value: `Json`, which the generated module imports
// from `reylo`.
import { CODEC_TYPE, leafCodec, type Codec, type Codecs } from "./codecs.ts";
import { admitsArray, asList, bareName, isFalseSchema, isMysqlSet, namedFields, nestsAnyDeep, schemaNests, schemaOf, type EngineType } from "./engine-type.ts";
import { columnKind, holdsDecimal, isDecimal, isRowKind, kindType as typeOfKind, NON_FINITE_TEXT, partsOf, RANGE_BOUNDS, type Dialect, type JsonDecimal, type JsonNumbers } from "./values.ts";

/** GeoJSON's type of each geometry subtype the type descriptor names (@types/geojson). */
const GEOJSON_TYPES: Readonly<Record<string, string>> = { point: "Point", linestring: "LineString", polygon: "Polygon", multipoint: "MultiPoint", multilinestring: "MultiLineString", multipolygon: "MultiPolygon", geometrycollection: "GeometryCollection" };

/** The type a codec gives a value of `t`: its own, for a SET's array an array of its members' type, by `member`, and for a geometry GeoJSON's of its subtype, whose `srid` a parameter (`input`) may leave out. */
function codecType(codec: Codec, t: EngineType, member: (t: EngineType) => string, input = false): string {
  if (codec === "geometry") return `import("geojson").${(t.kind === "geometry" && t.subtype !== undefined && GEOJSON_TYPES[t.subtype]) || "Geometry"} & { srid${input ? "?" : ""}: number }`;
  if (codec === "set:array" && t.kind === "array" && isMysqlSet(t)) {
    const element = member(t.element.type);
    return /[|&]/.test(element) ? `(${element})[]` : `${element}[]`;
  }
  return CODEC_TYPE[codec];
}

/** A Postgres range of bounds of the type `bound`, as `.run()` returns it, and as a parameter takes it (`input`), its brackets `[)` where it leaves them out (src/values.ts). */
const rangeOf = (bound: string, input = false) => `{ empty: true } | { lower?: ${bound}; upper?: ${bound}; bounds${input ? "?" : ""}: ${RANGE_BOUNDS.map((b) => JSON.stringify(b)).join(" | ")} }`;

/** Any JSON value, as a module names it: the type `reylo` exports. */
export const JSON_TYPE = "Json";

/** What a JSON parameter with no schema takes, the type `reylo` exports: any value `JSON.stringify` writes. */
export const JSON_INPUT_TYPE = "JsonInput";

/**
 * How a decimal inside a document is read (src/values.ts, `JsonDecimal`), as a decimal column is:
 * its digits, or the value `js.codecs.decimal` gives it. A SQLite decimal is a number, inside a
 * document too, and ClickHouse builds no document, so none is read there.
 */
export function jsonDecimal(dialect: Dialect, codecs: Codecs = {}): JsonDecimal | undefined {
  if (dialect === "sqlite" || dialect === "clickhouse") return undefined;
  const v = codecs.decimal;
  return v === undefined || v === "string" ? "decimal" : `decimal:${v}`;
}

/**
 * How a decimal inside a document is typed: the type `at`, its plan's leaf, reads it as, and the
 * dialect, whose union rule (`unionPlan`) decides where it is read at all.
 */
type DecimalReading = { readonly type: string; readonly at: JsonDecimal; readonly dialect: Dialect };

/** The reading of a decimal inside a document of `dialect` under `codecs`; undefined where it stays the number JSON gives. */
function decimalReading(dialect: Dialect, codecs: Codecs): DecimalReading | undefined {
  const at = jsonDecimal(dialect, codecs);
  return at === undefined ? undefined : { type: at === "decimal" ? "string" : CODEC_TYPE[at as Codec], at, dialect };
}

/** A type that may also be null. `Json` already admits null, which a NOT NULL `jsonb` column can hold, so it reads the same either way, as does `JsonInput`, and so does a union one of whose members is `null`, as the type a JSON Schema gives JSON that may be JSON's null is. */
export const orNull = (type: string) => (type === JSON_TYPE || type === JSON_INPUT_TYPE || unionMembers(type).includes("null") ? type : `${type} | null`);

/** The members of a rendered type's outermost union, each as written: the type itself where it is none. A member's own parts, and a string, hold no member. */
export function unionMembers(type: string): string[] {
  const members: string[] = [];
  let depth = 0;
  let quote: string | undefined;
  let start = 0;
  for (let i = 0; i < type.length; i++) {
    const c = type[i]!;
    if (quote !== undefined) {
      if (c === "\\") i++;
      else if (c === quote) quote = undefined;
    } else if (c === '"' || c === "'" || c === "`") quote = c;
    else if ("([{<".includes(c)) depth++;
    else if (")]}>".includes(c)) depth--;
    else if (depth === 0 && type.startsWith(" | ", i)) {
      members.push(type.slice(start, i));
      start = i + 3;
      i += 2;
    }
  }
  members.push(type.slice(start));
  return members;
}

export const ident = (name: string) => (/^[A-Za-z_$][\w$]*$/.test(name) ? name : JSON.stringify(name));

/**
 * `codecs`: the project file's `js.codecs`, which give a value of a family another type at every
 * position outside JSON (src/codecs.ts).
 */
export function renderType(t: EngineType, dialect: Dialect = "postgres", codecs: Codecs = {}): string {
  const codec = leafCodec(t, dialect, codecs);
  if (codec !== undefined) return codecType(codec, t, (e) => renderType(e, dialect));
  switch (t.kind) {
    // An enum's labels, a CHECK's list, or a literal.
    case "enum":
      return enumLiteral(t, renderType(t.type, dialect, codecs));
    case "literal":
      return renderType(asList(t), dialect, codecs);
    case "tuple":
      return tupleOf(t, (e) => renderType(e, dialect, codecs));
    case "array": {
      // A MySQL SET is a Set of its members, and its text on another database.
      if (isMysqlSet(t)) return dialect === "mysql" ? `Set<${renderType(t.element.type, dialect, codecs)}>` : "string";
      const kind = columnKind(t, dialect);
      if (!kind.endsWith("[]")) return typeOfKind(kind);
      // Postgres lets any array hold NULL elements, whatever a column's NOT NULL says, so a result's
      // elements may be null unless the statement builds the array from values it shows are not
      // (`array[1, 2]`, `array_agg` over a NOT NULL column). A parameter's are strict
      // (`renderParamType`).
      const item = renderType(t.element.type, dialect, codecs);
      const inner = t.element.nullable ? orNull(item) : item;
      if (nestsAnyDeep(t) && inner !== "never") return `NestedArray<${inner}>`;
      // An array of arrays reads `(number | null)[][]`: an inner array takes no more parentheses, but a union of them does.
      return /[|&]/.test(inner) && (unionMembers(inner).length > 1 || !/^(?:\(.*\)\[\]|NestedArray<.*>)(?:\[\])*$/.test(inner)) ? `(${inner})[]` : `${inner}[]`;
    }
    case "struct":
      // A Postgres row value, and a geometric type, is an object of its fields, each as a column
      // of its type is (src/values.ts), and so is a ClickHouse tuple whose elements have names. Of
      // two fields of one name the object keeps the last, as the decoder does.
      if (dialect === "postgres" || dialect === "clickhouse") return namedFields(t).length ? `{ ${lastOfEachName(namedFields(t)).map((f) => `${ident(f.name)}: ${(f.nullable ? orNull : (x: string) => x)(renderType(f.type, dialect, codecs))}`).join("; ")} }` : "Record<never, never>";
      break;
    // A JSON value: the JSON its schema describes, what a statement built as its database writes
    // it or what a CHECK admits, or any JSON.
    case "json":
      return t.schema === undefined ? JSON_TYPE : schemaType(schemaOf(t), false, false, decimalReading(dialect, codecs), true);
    case "tagged_union":
      // A tagged union is one alternative, `{ tag, value }`.
      return t.alternatives.length ? t.alternatives.map((a) => `{ tag: ${JSON.stringify(a.tag)}; value: ${a.nullable ? orNull(renderType(a.type, dialect, codecs)) : renderType(a.type, dialect, codecs)} }`).join(" | ") : "never";
    // A ClickHouse Variant's value is its member's own, read as a column of that type is
    // (src/drivers-clickhouse.ts), so its type is the union of its members'; a member of no known
    // type leaves any value. A codec of the Variant whole, whose members are all of its family,
    // took it above; past that no codec reaches a member, since the value no longer says which
    // member it is (src/codecs.ts, `planOf`).
    case "union": {
      if (dialect !== "clickhouse") break;
      const members = [...new Set(t.members.map((m) => renderType(m, dialect)))];
      return members.includes("unknown") ? "unknown" : members.join(" | ");
    }
    // A Postgres range is an object of its bounds, a multirange an array of ranges.
    case "range":
    case "multirange":
      if (dialect === "postgres") {
        const range = rangeOf(renderType(t.subtype, dialect, codecs));
        return t.kind === "range" ? range : `(${range})[]`;
      }
      break;
    case "never":
      return "never";
    // A value nothing types (SQLite's `json_extract`, a column of no declared type) may be any value.
    case "unknown":
      return "unknown";
  }
  return typeOfKind(columnKind(t, dialect));
}

/**
 * What the run time reads inside a JSON value (src/values.ts, `numbersInJson`), by its schema: on
 * every dialect but ClickHouse, an integer that may pass 2^53 - 1, whose number JSON.parse may
 * already have rounded and the run time refuses, `"integer"` for a 64-bit one, `"unsigned"` for one
 * never below zero, and `"unbounded"` for one of any size; a decimal, which the run time reads from
 * its text (`jsonDecimal`); on Postgres, each array whose items hold no array, which the run time
 * holds to that one level, `flat`, as Postgres holds no array to the dimensions its type has, or
 * reads at any depth where the project lets arrays nest, `deep`; `items`, `elements`, `keys` and
 * `others` for where those stand; undefined where it holds none. Outside a JSON value it walks a
 * Postgres array of them, and a row value's fields.
 */
export function jsonNumbers(t: EngineType, dialect: Dialect = "postgres", codecs: Codecs = {}): JsonNumbers | undefined {
  switch (t.kind) {
    case "array": {
      if (dialect !== "postgres" || !columnKind(t, "postgres").endsWith("[]")) return undefined;
      const items = jsonNumbers(t.element.type, dialect, codecs);
      return items === undefined ? undefined : { items, ...(nestsAnyDeep(t) ? { deep: true as const } : {}) };
    }
    case "struct":
      return dialect === "postgres" ? objectPlan(lastOfEachName(namedFields(t)).map((f) => [f.name, jsonNumbers(f.type, dialect, codecs)])) : undefined;
    case "json":
      return dialect === "clickhouse" || t.schema === undefined ? undefined : schemaNumbers(schemaOf(t), dialect, jsonDecimal(dialect, codecs), true);
    default:
      return undefined;
  }
}

/**
 * Whether a schema admits at its top a value of a type `kind` takes, or one `literal` takes of the
 * values it lists; any value where it names no type.
 */
function admits(schema: unknown, kind: (type: string, m: Record<string, unknown>) => boolean, literal: (v: unknown) => boolean): boolean {
  if (isFalseSchema(schema)) return false;
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return true;
  const m = schema as Record<string, unknown>;
  if (Array.isArray(m.anyOf)) return m.anyOf.some((s) => admits(s, kind, literal));
  if (Array.isArray(m.enum)) return m.enum.some(literal);
  if ("const" in m) return literal(m.const);
  const types = kindsOf(m);
  return !types.length || types.some((type) => kind(type, m));
}

/** Whether a schema admits a number at its top, which a decimal's reading would take for its digits. */
const admitsNumber = (schema: unknown) => admits(schema, (type) => type === "number" || type === "integer", (v) => typeof v === "number");

/** Text formats whose values never spell NaN's or an infinity's text: Postgres writes a time's infinity in lower case. */
const WORDLESS_FORMATS: readonly unknown[] = ["uuid", "date", "time", "date-time", "email"];

/** Whether a schema admits at its top the text Postgres writes for a decimal's NaN or infinities, which a decimal codec takes. */
const admitsNonFiniteText = (schema: unknown) => admits(schema, (type, m) => type === "string" && !WORDLESS_FORMATS.includes(m.format), (v) => typeof v === "string" && NON_FINITE_TEXT.includes(v));

/** Whether a bound is written, and is one up to which a double holds every integer. */
const safe = (n: unknown) => typeof n === "number" && Math.abs(n) <= Number.MAX_SAFE_INTEGER;

/**
 * Where JSON a schema describes holds what the run time reads ([`jsonNumbers`]): an integer that may
 * pass 2^53 - 1, as every one may but those its bounds hold within it, a decimal, which its `format`
 * says, read as `decimal` says where it stands inside an array or an object (not at the `root`,
 * where a document is a lone number, whose text no reader keeps), and on Postgres an array whose
 * items hold no array.
 */
function schemaNumbers(schema: unknown, dialect: Dialect, decimal: JsonDecimal | undefined, root = false): JsonNumbers | undefined {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return undefined;
  const key = `${dialect} ${decimal} ${root}`, known = planned.get(schema) ?? new Map<string, JsonNumbers | undefined>();
  if (!known.has(key)) known.set(key, numbersOf(schema as Record<string, unknown>, dialect, decimal, root));
  planned.set(schema, known);
  return known.get(key);
}

/**
 * Each schema's plan (`schemaNumbers`) by its dialect, decimal reading and place, made once: a
 * union read by its alternatives' whole plans (`reading`) plans again what its keys did. A plan is
 * never changed once made (`agreement` joins a copy).
 */
const planned = new WeakMap<object, Map<string, JsonNumbers | undefined>>();

function numbersOf(m: Record<string, unknown>, dialect: Dialect, decimal: JsonDecimal | undefined, root: boolean): JsonNumbers | undefined {
  if (Array.isArray(m.anyOf)) return unionPlan(m.anyOf, dialect, decimal, root).at;
  const kinds = kindsOf(m);
  if (decimal !== undefined && !root && isDecimalSchema(m)) return decimal;
  // An integer beside a number is read as that number, which a double is.
  if (kinds.includes("integer") && !kinds.includes("number")) {
    if (m.format === "int64" || m.format === "uint64") return m.format === "uint64" ? "unsigned" : "integer";
    // One of no width is a CHECK's, which jsonb keeps at any size, and MySQL to 64 bits.
    return safe(m.minimum) && safe(m.maximum) ? undefined : dialect === "mysql" ? "unsigned" : "unbounded";
  }
  // A CHECK's list has no type beside it, and a number in one past 64 bits is taken for a float.
  if (!kinds.length && Array.isArray(m.enum)) return m.enum.some((v) => typeof v === "number" && !safe(v) && Math.abs(v) <= 2 ** 64) ? "unsigned" : undefined;
  if (kinds.includes("array")) {
    const elements = Array.isArray(m.prefixItems) ? m.prefixItems.map((s) => schemaNumbers(s, dialect, decimal)) : [];
    return arrayPlan(elements, typeof m.items === "object" ? schemaNumbers(m.items, dialect, decimal) : undefined, arrayForm(m, dialect));
  }
  if (kinds.includes("object")) {
    const others = typeof m.additionalProperties === "object" ? schemaNumbers(m.additionalProperties, dialect, decimal) : undefined;
    return objectPlan(Object.entries(propertiesOf(m)).map(([key, s]) => [key, schemaNumbers(s, dialect, decimal)]), others);
  }
  return undefined;
}

/** Whether a schema's types are `kind`, null beside it or not. */
const only = (kinds: string[], kind: string) => kinds.includes(kind) && kinds.every((k) => k === kind || k === "null");

/**
 * The plan of an array whose tuple positions read as `elements` and whose other items as `items`,
 * none where neither reads anything; a position with no reading is recorded where the items have
 * one, which isn't its value's.
 */
function arrayPlan(elements: (JsonNumbers | undefined)[], items: JsonNumbers | undefined, form: ArrayForm): JsonNumbers | undefined {
  if (items === undefined && elements.every((at) => at === undefined) && !form.flat) return undefined;
  const recorded = elements.some((at) => at !== undefined || items !== undefined);
  return { items: items ?? false, ...(recorded ? { elements: elements.map((at) => at ?? null) } : {}), ...form };
}

/**
 * The plan of an object whose named keys read as `keys` and any other as `others`, none where
 * neither reads anything; a key with no reading is recorded where the others have one, which isn't
 * its value's.
 */
function objectPlan(keys: (readonly [string, JsonNumbers | undefined])[], others?: JsonNumbers): JsonNumbers | undefined {
  const named = keys.flatMap(([key, at]) => (at !== undefined || others !== undefined ? [[key, at ?? null] as const] : []));
  return named.length || others !== undefined ? { keys: named, ...(others === undefined ? {} : { others }) } : undefined;
}

/**
 * How a plan reads an array beyond its items: an array a statement built holds no deeper array than
 * its items, but one Postgres wrote from a Postgres array may, since Postgres holds no array to the
 * dimensions its type has. Where the project lets such an array nest, its items are read at any
 * depth (`deep`); else on Postgres an array whose items hold no array is held to one (`flat`), but
 * for one that is always empty, which no Postgres array's type is.
 */
function arrayForm(m: Record<string, unknown>, dialect: Dialect): ArrayForm {
  const nests = schemaNests(m);
  const flat = dialect === "postgres" && !nests && m.prefixItems === undefined && m.items !== undefined && !isFalseSchema(m.items) && !admitsArray(m.items);
  return { ...(nests ? { deep: true as const } : {}), ...(flat ? { flat: true as const } : {}) };
}

/**
 * What a union's alternatives are read by (`schemaNumbers`), `at`, and whether its decimals are read
 * as their digits beneath it, `decimals`. A decimal's reading converts what it reaches, so it holds
 * only where the alternatives agree on one plan (`reading`); else the union is read as it would be
 * with no decimal read, each decimal beneath it the number JSON gives, and so typed (`schemaType`).
 */
function unionPlan(alternatives: unknown[], dialect: Dialect, decimal: JsonDecimal | undefined, root: boolean): { at: JsonNumbers | undefined; decimals: boolean } {
  const at = reading(alternatives, dialect, decimal, root, true);
  if (at !== null || decimal === undefined) return { at: at ?? undefined, decimals: true };
  return { at: reading(alternatives, dialect, undefined, root, true) ?? undefined, decimals: false };
}

/** Whether a reading reaches text a decimal's codec takes for NaN's or an infinity's that isn't the decimal's (`sharedGuards`). */
type Strays = { found: boolean };

/**
 * The plan a union's alternatives are read by, null where their decimals agree on none. A value is
 * read by its own kind (src/values.ts, `read`), so the alternatives that may hold a value of one
 * kind are read as a union of their own (`ofKind`): each alternative by itself, a union among them
 * as its alternatives, or, where decimals agree on no plan so, each union among them by its own
 * plan, as it is typed. The values one key or position holds across the alternatives are such a
 * union too, but one the schema doesn't name (`named`), so no text among them is the decimal's.
 */
function reading(alternatives: unknown[], dialect: Dialect, decimal: JsonDecimal | undefined, root: boolean, named: boolean): JsonNumbers | undefined | null {
  const byKind = (all: unknown[]) => KINDS.map((kind) => all.filter((s) => admitsKind(s, kind)));
  const read = (values: unknown[], i: number) => ofKind(values, KINDS[i]!, dialect, decimal, root, named);
  const members = byKind(flattened(alternatives));
  let kinds = members.map(read);
  if (kinds.includes(null)) {
    // A kind whose values hold no union reads as it did.
    const same = (values: unknown[], i: number) => values.length === members[i]!.length && values.every((s, n) => s === members[i]![n]);
    kinds = byKind(alternatives).map((values, i) => (same(values, i) ? kinds[i] : read(values, i)));
  }
  return kinds.includes(null) ? null : either(kinds);
}

/** The kinds of value a plan reads apart, in the order an `either` holds them (src/values.ts): a number or text, an array, an object. */
const KINDS = ["value", "array", "object"] as const;
type ValueKind = (typeof KINDS)[number];

/** Whether a schema admits at its top a value of `kind` a reading may change or refuse. */
const admitsKind = (schema: unknown, kind: ValueKind) =>
  kind === "array" ? admitsArray(schema) : kind === "object" ? admits(schema, (type) => type === "object", (v) => v !== null && typeof v === "object" && !Array.isArray(v)) : admitsNumber(schema) || admitsNonFiniteText(schema);

/** The schemas of values that may hold an array in an array, which a plan lets through (src/values.ts). */
type Nested = NonNullable<Extract<JsonNumbers, { either: unknown }>["nested"]>;

/** The schemas a plan of several readings lets nest. */
const nestedOf = (at: JsonNumbers | undefined | null): Nested => (at && typeof at === "object" && "either" in at && at.nested) || [];

/** One plan of several readings (src/values.ts), each once, and what they let nest beside `nested`. */
function either(readings: (JsonNumbers | undefined | null)[], nested: Nested = []): JsonNumbers | undefined {
  const all = readings.flatMap((at) => (at ? partsOf(at) : [])), schemas = [...readings.flatMap(nestedOf), ...nested];
  const parts = all.length > 1 ? [...new Map(all.map((part) => [JSON.stringify(part), part])).values()] : all;
  return parts.length > 1 || (parts.length && schemas.length) ? { either: parts, ...(schemas.length ? { nested: schemas } : {}) } : parts[0];
}

/** A plan's reading of `kind`, none where it has none. */
const readingOf = (at: JsonNumbers | undefined, kind: ValueKind): JsonNumbers | undefined =>
  at && either(partsOf(at).filter((part) => kind === (typeof part === "string" ? "value" : "items" in part ? "array" : "object")), nestedOf(at).filter((s) => admitsKind(s, kind)));

/**
 * What a union's values of one kind read as, null where their decimals agree on no plan: objects
 * whose keys are known key by key (`byKey`), arrays of one form position by position
 * (`byPosition`), and any others as their own plans agree (`agreement`).
 */
function ofKind(values: unknown[], kind: ValueKind, dialect: Dialect, decimal: JsonDecimal | undefined, root: boolean, named: boolean): JsonNumbers | undefined | null {
  if (!values.length) return undefined;
  if (kind === "object") {
    const objects = values.map(closedProperties).filter((properties) => properties !== undefined);
    if (objects.length === values.length) return byKey(objects, dialect, decimal);
  }
  if (kind === "array") {
    const arrays = values.map((s) => listed(s, dialect)).filter((array) => array !== undefined);
    if (arrays.length === values.length && arrays.every((a) => shape(a) === shape(arrays[0]!))) return byPosition(arrays, dialect, decimal);
  }
  return agreement(values, kind, dialect, decimal, root, named);
}

/**
 * The plan values of one kind agree on by their own plans, null where their decimals agree on none:
 * the one they share (`sharedPlan`), or, where their plans differ, all of them (`either`). A guard,
 * which only refuses, never decides whether decimals agree: where the values differ in their guards
 * alone, they are read by those and then by the decimals they share.
 */
function agreement(values: unknown[], kind: ValueKind, dialect: Dialect, decimal: JsonDecimal | undefined, root: boolean, named: boolean): JsonNumbers | undefined | null {
  const plans = values.map((s) => readingOf(schemaNumbers(s, dialect, decimal, root), kind));
  const read = plans.filter((at) => at !== undefined);
  const shared = sharedPlan(values, plans, kind, named);
  if (shared !== "differ") return shared;
  if (read.some(holdsDecimal)) {
    const decimals = sharedPlan(values, plans.map(decimalsOf), kind, named);
    return decimals === "differ" || decimals === null ? null : either([agreement(values, kind, dialect, undefined, root, named), decimals]);
  }
  // Integers read differently are read as the widest, which refuses all the others do.
  if (kind === "value") return read.includes("unbounded") ? "unbounded" : "unsigned";
  // An array too deep for one of them may be another's own, which that one's schema tells.
  return either(read, read.some(holdsFlat) ? (values.filter(nestsArrays) as Nested) : []);
}

/**
 * The plan every value that reads anything has (`sameReader`), `"differ"` where they have several. It
 * keeps, beside a value with no plan, every guard the value doesn't contradict (`sharedGuards`); one
 * that reads a decimal is null where such a value may hold a number anywhere, or text the decimal's
 * codec takes for NaN's or an infinity's: such text is the decimal's only where the type holds the
 * two at one place, as members of a union the schema names (`named`).
 */
function sharedPlan(values: unknown[], plans: (JsonNumbers | undefined)[], kind: ValueKind, named: boolean): JsonNumbers | undefined | null | "differ" {
  const read = plans.filter((at) => at !== undefined);
  if (!read.length) return undefined;
  let shared = read.length > 1 ? copied(read[0]!) : read[0]!;
  if (!read.slice(1).every((at) => sameReader(shared, at))) return "differ";
  const strays: Strays = { found: false };
  for (const [i, schema] of values.entries()) {
    if (plans[i] !== undefined) continue;
    const beside = { anyOf: flattened([schema]).filter((s) => admitsKind(s, kind)) };
    if (holdsDecimal(shared) && holdsNumber(beside)) return null;
    const kept = sharedGuards(shared, beside, strays, named);
    if (kept === undefined) return undefined;
    shared = kept;
  }
  return strays.found ? null : shared;
}

/** A plan's decimals alone, without the integers and the levels it guards. */
function decimalsOf(at: JsonNumbers | undefined): JsonNumbers | undefined {
  if (at === undefined || typeof at === "string") return isDecimal(at) ? at : undefined;
  if ("either" in at) return either(at.either.map(decimalsOf));
  const inner = (at: JsonNumbers | false | null | undefined) => decimalsOf(at || undefined);
  return "items" in at ? arrayPlan((at.elements ?? []).map(inner), inner(at.items), at.deep ? { deep: true } : {}) : objectPlan(at.keys.map(([key, at]) => [key, inner(at)]), inner(at.others));
}

/** Whether a plan holds an array to one dimension anywhere. */
function holdsFlat(at: JsonNumbers | false | null | undefined): boolean {
  if (!at || typeof at === "string") return false;
  if ("either" in at) return at.either.some(holdsFlat);
  return "items" in at ? at.flat === true || holdsFlat(at.items) || (at.elements ?? []).some(holdsFlat) : holdsFlat(at.others) || at.keys.some(([, inner]) => holdsFlat(inner));
}

/** Whether a value a schema admits may hold an array in an array. */
const nestsArrays = (schema: unknown): boolean =>
  flattened([schema]).some((s) => {
    const m = (s !== null && typeof s === "object" ? s : {}) as Record<string, unknown>;
    const items = admitsArray(s) ? [m.items ?? true, ...(Array.isArray(m.prefixItems) ? m.prefixItems : [])] : [];
    return items.some((item) => admitsArray(item) || nestsArrays(item)) || (admitsKind(s, "object") && [...Object.values(propertiesOf(m)), unnamed(m)].some(nestsArrays));
  });

/** A plan whose objects may change (`sameReader` merges `nested` into its first), the schemas it lets nest shared. */
const copied = <T>(at: T): T =>
  (Array.isArray(at) ? at.map(copied) : at !== null && typeof at === "object" ? Object.fromEntries(Object.entries(at).map(([k, v]) => [k, k === "nested" ? v : copied(v)])) : at) as T;

/**
 * The plan of a union of arrays of one form (`shape`): each position reads as the values the
 * arrays that may hold it hold there (`settled`), each list's items or each tuple's own position.
 * Null where a position's values agree on no plan.
 */
function byPosition(arrays: Listed[], dialect: Dialect, decimal: JsonDecimal | undefined): JsonNumbers | undefined | null {
  const width = Math.max(...arrays.map((a) => a.prefix.length));
  const at = (i: number) => settled(arrays.flatMap((a) => (i < a.prefix.length ? [a.prefix[i]] : isFalseSchema(a.items) ? [] : [a.items])), dialect, decimal);
  const elements = Array.from({ length: width }, (_, i) => at(i)), items = at(width);
  if (items === null || elements.includes(null)) return null;
  return arrayPlan(elements as (JsonNumbers | undefined)[], items, arrays[0]!.form);
}

/**
 * The plan of a union of objects whose keys are known (`closedProperties`): an object never holds a key
 * it doesn't name, and a plan of keys reads no value but an object, so each key reads as the values
 * the objects that name it hold there (`settled`). Null where a key's values agree on no plan.
 */
function byKey(objects: Record<string, unknown>[], dialect: Dialect, decimal: JsonDecimal | undefined): JsonNumbers | undefined | null {
  const groups = new Map<string, unknown[]>();
  for (const properties of objects) for (const [key, s] of Object.entries(properties)) groups.get(key)?.push(s) ?? groups.set(key, [s]);
  const keys: [string, JsonNumbers | undefined][] = [];
  for (const [key, values] of groups) {
    const at = settled(values, dialect, decimal);
    if (at === null) return null;
    keys.push([key, at]);
  }
  return objectPlan(keys);
}

/** What the values one key or position holds across a union's alternatives read as: one value by its own plan, several as a union of them. */
const settled = (values: unknown[], dialect: Dialect, decimal: JsonDecimal | undefined): JsonNumbers | undefined | null =>
  values.length === 1 ? schemaNumbers(values[0], dialect, decimal) : reading(values, dialect, decimal, false, false);

/** A union's alternatives, each union among them as its own. */
const flattened = (alternatives: unknown[]): unknown[] =>
  alternatives.flatMap((s) => (s !== null && typeof s === "object" && Array.isArray((s as Record<string, unknown>).anyOf) ? flattened((s as Record<string, unknown>).anyOf as unknown[]) : [s]));

/** The properties of an object schema that admits no key it doesn't name (`unnamed`), null beside it or not. */
function closedProperties(schema: unknown): Record<string, unknown> | undefined {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return undefined;
  const m = schema as Record<string, unknown>;
  return only(kindsOf(m), "object") && isFalseSchema(unnamed(m)) ? propertiesOf(m) : undefined;
}

type ArrayForm = { deep?: true; flat?: true };

/**
 * An array's tuple positions, the items past them, and the form its plan gives it (`arrayForm`): a
 * list, which holds its items at every position, or a tuple, which holds nothing past its own.
 */
type Listed = { prefix: unknown[]; items: unknown; form: ArrayForm };

/**
 * What an array schema holds at each position (`Listed`), null beside it or not; none for a tuple
 * that may hold items past its positions, whose items would be read again at each of another
 * tuple's positions.
 */
function listed(schema: unknown, dialect: Dialect): Listed | undefined {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return undefined;
  const m = schema as Record<string, unknown>;
  const prefix = Array.isArray(m.prefixItems) ? m.prefixItems : [], items = m.items ?? true;
  return only(kindsOf(m), "array") && (!prefix.length || isFalseSchema(items)) ? { prefix, items, form: arrayForm(m, dialect) } : undefined;
}

/** What a union's arrays must share to be read position by position: their plan's form, and whether each is a list or a tuple, whose items would otherwise be read at each of a tuple's positions. */
const shape = (a: Listed) => JSON.stringify([a.form, isFalseSchema(a.items)]);

/** An object schema's `properties`, none where it names none. */
const propertiesOf = (m: Record<string, unknown>): Record<string, unknown> =>
  m.properties !== null && typeof m.properties === "object" && !Array.isArray(m.properties) ? (m.properties as Record<string, unknown>) : {};

/** Compare the newly built plans, collecting the shapes allowed to nest from every
 * alternative. They don't change where a number is read. */
function sameReader(first: unknown, next: unknown): boolean {
  if (first === next) return true;
  if (Array.isArray(first)) return Array.isArray(next) && first.length === next.length && first.every((v, i) => sameReader(v, next[i]));
  if (!first || !next || typeof first !== "object" || typeof next !== "object" || Array.isArray(next)) return false;
  const a = first as Record<string, unknown>, b = next as Record<string, unknown>;
  for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
    if (key === "nested") {
      if (Array.isArray(b.nested)) a.nested = [...(Array.isArray(a.nested) ? a.nested : []), ...b.nested];
    } else if (!sameReader(a[key], b[key])) return false;
  }
  return true;
}

/**
 * An alternative with no reader can put a nested tuple where another puts a flat array, so drop the
 * guards it contradicts. A 64-bit integer's guard stays whatever stands beside it: a number past
 * 2^53 there may be that integer rounded, so it is refused rather than returned. A decimal's stays
 * beside no other number (`agreement`); under a codec, text another value holds may be what the
 * codec takes for NaN's or an infinity's, which `strays` learns, but where the schema is a member of
 * the decimal's own union (`own`).
 */
function sharedGuards(at: JsonNumbers, schema: unknown, strays: Strays, own = false): JsonNumbers | undefined {
  const m = (schema !== null && typeof schema === "object" ? schema : {}) as Record<string, unknown>;
  if (isFalseSchema(schema)) return at;
  if (Array.isArray(m.anyOf)) return m.anyOf.reduce<JsonNumbers | undefined>((guard, s) => guard && sharedGuards(guard, s, strays, own), at);
  if (typeof at === "object" && "either" in at) {
    return either(at.either.map((inner) => sharedGuards(inner, schema, strays, own)), at.nested);
  }
  if (typeof at === "string") {
    if (!own && at.startsWith("decimal:") && admitsNonFiniteText(schema)) strays.found = true;
    return isDecimal(at) && admitsNumber(schema) ? undefined : at;
  }
  if (("enum" in m || "const" in m) && !holdsNumber(schema)) return "items" in at && at.flat && admitsArray(m) ? { ...at, nested: [...(at.nested ?? []), m] } : at;
  const kinds = kindsOf(m);
  if (kinds.length && !kinds.includes("items" in at ? "array" : "object")) return at;
  if ("items" in at) {
    const prefix = Array.isArray(m.prefixItems) ? m.prefixItems : [];
    const elements = [...(at.elements ?? [])];
    while (elements.length < prefix.length) elements.push(at.items || null);
    for (const [i, inner] of elements.entries()) {
      if (inner) elements[i] = sharedGuards(inner, i < prefix.length ? prefix[i] : m.items, strays) ?? null;
    }
    const items = at.items && (sharedGuards(at.items, m.items, strays) ?? false);
    // An enclosing union compares the plans. Add only exceptions to the default.
    while (elements.length > (at.elements?.length ?? 0) && JSON.stringify(elements.at(-1)) === JSON.stringify(items || null)) elements.pop();
    const kept = { ...at, items, ...(elements.length && { elements }) };
    if (kept.flat && (admitsArray(m.items) || prefix.some(admitsArray))) kept.nested = [...(at.nested ?? []), m];
    return items || elements.some(Boolean) || kept.flat ? kept : undefined;
  }
  const fields = (m.properties ?? {}) as Record<string, unknown>;
  const rest = unnamed(m);
  const keys = new Map(at.keys);
  if (at.others) for (const key of Object.keys(fields)) if (!keys.has(key)) keys.set(key, at.others);
  const extra = at.others && sharedGuards(at.others, rest, strays);
  for (const [key, inner] of keys) {
    const guard = inner && sharedGuards(inner, Object.hasOwn(fields, key) ? fields[key] : rest, strays);
    if (JSON.stringify(guard ?? null) === JSON.stringify(extra ?? null)) keys.delete(key);
    else keys.set(key, guard ?? null);
  }
  return keys.size || extra ? { keys: [...keys], ...(extra && { others: extra }) } : undefined;
}

/** Whether a schema admits a number anywhere in a value: at its top, or in an array's items or an object's values. */
function holdsNumber(schema: unknown): boolean {
  if (schema === false) return false;
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return true;
  const m = schema as Record<string, unknown>;
  if (isFalseSchema(m)) return false;
  if (Array.isArray(m.anyOf)) return m.anyOf.some(holdsNumber);
  const literal = (v: unknown): boolean => typeof v === "number" || (v !== null && typeof v === "object" && Object.values(v as object).some(literal));
  if (Array.isArray(m.enum)) return m.enum.some(literal);
  if ("const" in m) return literal(m.const);
  const kinds = kindsOf(m);
  if (!kinds.length || kinds.includes("number") || kinds.includes("integer")) return true;
  const inArray = kinds.includes("array") && (m.items === undefined || holdsNumber(m.items) || (Array.isArray(m.prefixItems) && m.prefixItems.some(holdsNumber)));
  const properties = m.properties !== null && typeof m.properties === "object" ? Object.values(m.properties as object) : [];
  const rest = unnamed(m);
  const inObject = kinds.includes("object") && (holdsNumber(rest) || properties.some(holdsNumber));
  return inArray || inObject;
}

/** What a value under a key an object schema doesn't name may be: a pattern's, or else `additionalProperties`'s. */
function unnamed(m: Record<string, unknown>): unknown {
  const patterns = m.patternProperties;
  if (patterns === null || typeof patterns !== "object" || Array.isArray(patterns) || !Object.keys(patterns).length) return m.additionalProperties ?? true;
  return { anyOf: [...Object.values(patterns), m.additionalProperties ?? true] };
}

/**
 * The TypeScript type of a JSON value the engine's canonical JSON Schema describes: the values a
 * CHECK's schema admits (engine/core/src/schema_type.rs), or a typed JSON parameter's or a
 * `json('…')` member's, where a schema that says nothing more is any JSON value, `Json`. An object
 * whose other keys may hold anything is typed by the keys it names alone: a TypeScript object type
 * admits other keys already, and one with no index signature flags a misspelled key, in a read or
 * in an object literal. One whose schema types its other keys, or that names none, says so with an
 * index signature, `Json | undefined` beside named keys, since TypeScript requires every named key's
 * type, `undefined` included for an optional one, to fit the signature. So does an open object that
 * is one of a union's objects (`besideObjects`): `"k" in v` narrows a union to the members that name
 * `k` or have a signature, and an open member that names no `k` may still hold one of any type.
 * `decimal`: how a decimal (`format: decimal`) is typed where the run time reads it from its text
 * (`jsonDecimal`), which takes the text Postgres writes beside it for NaN and the infinities, as a
 * decimal column's does: inside the document's arrays and objects, and beneath a union only where
 * its plan reads it (`unionPlan`). A document that is a lone number (`root`) is that JSON number,
 * whose text no reader keeps.
 */
export function schemaType(schema: unknown, besideObjects = false, input = false, decimal?: DecimalReading, root = false): string {
  if (schema === false) return "never";
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return JSON_TYPE;
  const m = schema as Record<string, unknown>;
  if (Array.isArray(m.anyOf)) {
    const shared = besideObjects || objectAlternatives(m) > 1;
    const plan = decimal === undefined ? undefined : unionPlan(m.anyOf, decimal.dialect, decimal.at, root);
    const reading = plan?.decimals === false ? undefined : decimal;
    const read = plan?.decimals === true && plan.at !== undefined && partsOf(plan.at).some((at) => typeof at === "string" && holdsDecimal(at)) && !root;
    return union(m.anyOf.map((s) => (read && nonFiniteText(s) ? "never" : schemaType(s, shared, input, reading, root))));
  }
  if (Array.isArray(m.enum)) return union(m.enum.map(literalType));
  if (m.not !== undefined) return "never";
  // A parameter's integer, `number | bigint`, holds every number it takes.
  const kinds = kindsOf(m).filter((kind, _, all) => !(input && kind === "number" && all.includes("integer")));
  if (decimal !== undefined && !root && isDecimalSchema(m)) return union([decimal.type, ...(kinds.includes("null") ? ["null"] : [])]);
  return kinds.length ? union(kinds.map((kind) => kindType(kind, m, besideObjects, input, decimal))) : JSON_TYPE;
}

/**
 * Whether a schema is a decimal's: `format: decimal` on a number, null beside it or not. One that
 * lists its values stays the JSON numbers it lists, typed as their literals, which its text may
 * write otherwise (`1.50` for `1.5`).
 */
function isDecimalSchema(schema: unknown): boolean {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return false;
  const m = schema as Record<string, unknown>;
  const kinds = kindsOf(m);
  return m.format === "decimal" && m.enum === undefined && !("const" in m) && only(kinds, "number");
}

/** Whether a schema is the text Postgres writes for a decimal's NaN or infinities, which the run time reads with the decimal beside it. */
function nonFiniteText(schema: unknown): boolean {
  const values = schema !== null && typeof schema === "object" ? (schema as Record<string, unknown>).enum : undefined;
  return Array.isArray(values) && values.every((v) => typeof v === "string" && NON_FINITE_TEXT.includes(v));
}

function kindsOf(m: Record<string, unknown>): string[] {
  return typeof m.type === "string" ? [m.type] : Array.isArray(m.type) ? m.type.filter((k): k is string => typeof k === "string") : [];
}

/** How many object types a schema's union holds: its object members, nested unions' and literal objects included. */
function objectAlternatives(schema: unknown): number {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return 0;
  const m = schema as Record<string, unknown>;
  if (Array.isArray(m.anyOf)) return m.anyOf.reduce((n: number, s) => n + objectAlternatives(s), 0);
  if (Array.isArray(m.enum)) return m.enum.filter((v) => v !== null && typeof v === "object" && !Array.isArray(v)).length;
  return kindsOf(m).includes("object") ? 1 : 0;
}

function kindType(kind: string, m: Record<string, unknown>, besideObjects: boolean, input: boolean, decimal: DecimalReading | undefined): string {
  switch (kind) {
    case "string": return "string";
    // A parameter's integer takes a BigInt too, written as its digits (src/values.ts, `writeJson`).
    case "integer": return input ? "number | bigint" : "number";
    case "number": return "number";
    case "boolean": return "boolean";
    case "null": return "null";
    case "array": {
      const prefix = Array.isArray(m.prefixItems) ? m.prefixItems.map((s) => schemaType(s, false, input, decimal)) : [];
      const rest = m.items === undefined ? JSON_TYPE : schemaType(m.items, false, input, decimal);
      if (!prefix.length && rest === "never") return "[]";
      if (schemaNests(m) && !prefix.length) return `NestedArray<${rest}>`;
      if (!prefix.length) return `${grouped(rest)}[]`;
      const min = typeof m.minItems === "number" ? m.minItems : 0;
      const items = prefix.map((item, i) => (i < min ? item : `${grouped(item)}?`));
      if (rest !== "never") items.push(`...${grouped(rest)}[]`);
      return `[${items.join(", ")}]`;
    }
    case "object": {
      const properties = m.properties !== null && typeof m.properties === "object" && !Array.isArray(m.properties) ? (m.properties as Record<string, unknown>) : {};
      const required = Array.isArray(m.required) ? m.required : [];
      const fields = Object.entries(properties).map(([key, value]) => `${ident(key)}${required.includes(key) ? "" : "?"}: ${schemaType(value, false, input, decimal)}`);
      const rest = m.additionalProperties === undefined || m.additionalProperties === false ? "never" : schemaType(m.additionalProperties, false, input, decimal);
      const open = m.additionalProperties === undefined || rest === JSON_TYPE;
      const signature = fields.length ? (rest !== "never" && rest !== JSON_TYPE) || (open && besideObjects) : rest !== "never";
      // A parameter's named field may hold a BigInt, which `Json` doesn't, so a signature beside one is `unknown`.
      if (signature) fields.push(`[key: string]: ${fields.length ? (input && fields.some((f) => f.includes("bigint")) ? "unknown" : `${JSON_TYPE} | undefined`) : rest}`);
      if (fields.length) return `{ ${fields.join("; ")} }`;
      return m.additionalProperties === undefined ? `Record<string, ${JSON_TYPE}>` : "Record<never, never>";
    }
    default: return JSON_TYPE;
  }
}

/** The TypeScript literal type of one JSON value. */
function literalType(v: unknown): string {
  if (v === null) return "null";
  if (typeof v === "string") return JSON.stringify(v);
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (Array.isArray(v)) return `[${v.map(literalType).join(", ")}]`;
  if (typeof v === "object") {
    const entries = Object.entries(v as Record<string, unknown>);
    return entries.length ? `{ ${entries.map(([key, x]) => `${ident(key)}: ${literalType(x)}`).join("; ")} }` : "Record<never, never>";
  }
  return "unknown";
}

/** Whether a type is literals of `primitive` alone: `"a"` of `string`, `1 | 2` of `number`, `true` of `boolean`. */
const literalOf = (part: string, primitive: string) =>
  part.split(" | ").every((p) => (primitive === "string" ? stringLiteral(p) : primitive === "number" ? /^-?\d+(\.\d+)?([eE][+-]?\d+)?n?$/.test(p) : primitive === "boolean" && (p === "true" || p === "false")));

/** Whether a type is one string's literal, as `literalType` writes it. */
function stringLiteral(part: string): boolean {
  try {
    return typeof JSON.parse(part) === "string";
  } catch {
    return false;
  }
}

/**
 * A union of JSON types: `Json` absorbs the rest, a primitive its literals (`string` takes the
 * `"infinity"` Postgres writes beside a date's text), and `never` adds nothing.
 */
function union(parts: string[]): string {
  // Each member once, where a part is a union itself: a member an earlier part has is left out.
  const seen = new Set<string>();
  const kept = parts.flatMap((part) => {
    const fresh = unionMembers(part).filter((member) => !seen.has(member));
    fresh.forEach((member) => seen.add(member));
    return fresh.length ? [fresh.join(" | ")] : [];
  });
  if (kept.includes(JSON_TYPE)) return JSON_TYPE;
  const real = kept.filter((p) => p !== "never" && !["string", "number", "boolean"].some((primitive) => kept.includes(primitive) && literalOf(p, primitive)));
  return real.length ? real.join(" | ") : "never";
}

/**
 * An enum's values as TypeScript's literal types, where its base renders as the primitive they are
 * values of: a truth value as itself, a number as a number or a BigInt's literal, text as a
 * string's. Any other base stands alone, a decimal's among them, whose text the database writes
 * at the scale it stores (`1.50`), where the format writes the value (`1.5`).
 */
function enumLiteral(t: Extract<EngineType, { kind: "enum" }>, base: string): string {
  const values = t.values.map((v) => v.value);
  switch (t.type.kind) {
    case "boolean":
      if (base === "boolean") return values.join(" | ");
      break;
    case "integer":
      if (base === "number") return values.join(" | ");
      if (base === "bigint") return values.map((v) => `${v}n`).join(" | ");
      break;
    case "float":
      if (base === "number") return values.join(" | ");
      break;
    case "string":
      if (base === "string") return values.map((v) => JSON.stringify(v)).join(" | ");
      break;
  }
  return base;
}

/** A tuple's TypeScript: its elements, then its optional ones with `?`, then its rest. */
function tupleOf(t: Extract<EngineType, { kind: "tuple" }>, render: (t: EngineType) => string): string {
  const slot = (s: { type: EngineType; nullable?: true }) => (s.nullable ? orNull(render(s.type)) : render(s.type));
  const items = [...t.elements.map(slot), ...(t.optional_elements ?? []).map((s) => `${grouped(slot(s))}?`), ...(t.rest ? [`...${grouped(slot(t.rest))}[]`] : [])];
  return `[${items.join(", ")}]`;
}

/** A type in parentheses where it is a union at its own top level, as an array's element or an optional tuple element must be. */
function grouped(ts: string): string {
  let depth = 0;
  let quoted = false;
  for (let i = 0; i < ts.length; i++) {
    const c = ts[i]!;
    if (quoted) {
      if (c === "\\") i++;
      else if (c === '"') quoted = false;
    } else if (c === '"') quoted = true;
    else if ("{([<".includes(c)) depth++;
    else if ("})]>".includes(c)) depth--;
    else if (c === "|" && depth === 0) return `(${ts})`;
  }
  return ts;
}

/**
 * The last of each name: a row a driver builds is an object, which keeps the last of two columns
 * of one name, and so does `JSON.parse` of two keys of one name. The engine reports the columns.
 */
export function lastOfEachName<T extends { name: string }>(items: readonly T[]): T[] {
  const last = new Map(items.map((item, i) => [item.name, i]));
  return items.filter((item, i) => last.get(item.name) === i);
}

/**
 * The type a parameter accepts: what `run` returns for its SQL type, so that a row goes back in as
 * it came out (the round-trip rule), and what else every driver binds
 * the same way. Every Postgres and MySQL driver binds a number, a BigInt or a digit string for a
 * 64-bit integer, so `limit :n` takes a number. On MySQL the engine types a parameter by the
 * column it is written to or compared with (engine/mysql `column_types`), since the prepare
 * describes every integer context as a BIGINT and every BIT one alike: a BIGINT column's is
 * `int8`, a TINYINT(1)'s or a BIT(1)'s `bool|int4`, which takes the truth value the row returns;
 * a SQLite BOOLEAN column's takes it too, beside whatever else a NUMERIC column stores, and `src/sqlite-values.ts` binds it as 1 or 0. A `timestamptz` is
 * an instant, which `run` returns as its ISO 8601 text in UTC, and takes that text, or any that
 * names its zone (`src/writers.ts`), and no `Date`, which `date.toISOString()` writes as such a
 * string. A `timestamp` or a `date` (MySQL's DATETIME and TIMESTAMP are the engine's
 * `timestamp`) is a wall-clock reading with no zone, and the drivers write a `Date`'s in different
 * zones, the app's (pg, mysql2), the server's (postgres.js) or UTC (PGlite, Bun.sql), so it takes
 * the text alone. An array parameter's elements take no NULL, as a parameter with a cast is its
 * cast's type: a NULL element
 * of `= any(:ids)` matches nothing. An array inside a structured
 * parameter's member (`inRow`) keeps NULL elements, which `src/rows.ts` binds, so an array a
 * statement builds with NULL elements (`array_agg` over a left join is `(string | null)[]`) goes
 * back into a row.
 */
export function renderParamType(t: EngineType, dialect: Dialect = "postgres", inRow = false, members?: readonly { readonly written: string }[], codecs: Codecs = {}, elementKey?: string): string {
  // A family the project file's `js.codecs` gives another type takes that type alone.
  const codec = leafCodec(t, dialect, codecs);
  if (codec !== undefined) return codecType(codec, t, (e) => renderParamType(e, dialect, true), true);
  const kind = columnKind(t, dialect);
  // A ClickHouse parameter's type says all of it: whether an array's elements or a tuple's may be
  // NULL, and a tuple's names. A wide integer takes a BigInt, or a number that is whole.
  if (dialect === "clickhouse") {
    const slot = (s: { type: EngineType; nullable?: boolean }) => (s.nullable ? orNull : (x: string) => x)(renderParamType(s.type, dialect, false, undefined, codecs));
    if (t.kind === "array") {
      return `${grouped(slot(t.element))}[]`;
    }
    if (t.kind === "struct") return namedFields(t).length ? `{ ${lastOfEachName(namedFields(t)).map((f) => `${ident(f.name)}: ${slot(f)}`).join("; ")} }` : "Record<never, never>";
    if (t.kind === "tuple") return `[${t.elements.map(slot).join(", ")}]`;
    if (kind === "int8") return "number | bigint";
  }
  // A JSON parameter takes the JSON a result of its type holds, which `.run()` writes with
  // `JSON.stringify`, so one with no schema takes whatever that writes, a value with a `toJSON()`
  // among them; its null is JSON's null where the statement takes no SQL NULL (src/statement.ts),
  // so `JsonInput` admits it either way.
  if (t.kind === "json") return t.schema === undefined ? JSON_INPUT_TYPE : schemaType(schemaOf(t), false, true);
  // A structured parameter: one row, or an array of rows, each key as a parameter of its type
  // takes it, `?` where the caller may leave it out, `| null` where it may be null.
  if (members !== undefined) {
    const record = t.kind === "struct" ? t : t.kind === "array" && t.element.type.kind === "struct" ? t.element.type : undefined;
    if (record !== undefined) {
      const fields = namedFields(record).map((f) => {
        // A JSON array inside a member is read as one more dimension, so a jsonb[] member's element is any JSON but an array (src/rows.ts).
        const element = f.type.kind === "array" && dialect === "postgres" && columnKind(f.type, dialect) === "json[]" && f.type.element.type.kind === "json" ? f.type.element.type : undefined;
        const type = element ? `(Exclude<${renderParamType(element, dialect, true, undefined, codecs)}, readonly unknown[]> | null)[]` : renderParamType(f.type, dialect, true, undefined, codecs);
        return `${ident(f.name)}${f.optional ? "?" : ""}: ${f.nullable ? orNull(type) : type}`;
      });
      const row = fields.length ? `{ ${fields.join("; ")} }` : "Record<never, never>";
      return t.kind === "struct" ? row : `readonly ${row}[]`;
    }
  }
  if (dialect === "postgres" && (t.kind === "range" || t.kind === "multirange")) {
    const range = rangeOf(renderParamType(t.subtype, dialect, false, undefined, codecs), true);
    return t.kind === "range" ? range : `(${range})[]`;
  }
  // A Postgres row value takes an object of its fields, each as a member of a structured parameter
  // takes it, null where the field may be; a geometric type the object it returns.
  if (dialect === "postgres" && t.kind === "struct" && members === undefined && kind !== "text") {
    if (!isRowKind(kind)) return renderType(t, dialect, codecs);
    return namedFields(t).length ? `{ ${lastOfEachName(namedFields(t)).map((f) => `${ident(f.name)}${f.optional ? "?" : ""}: ${(f.nullable ? orNull : (x: string) => x)(renderParamType(f.type, dialect, true, undefined, codecs))}`).join("; ")} }` : "Record<never, never>";
  }
  if (dialect !== "sqlite") {
    if (kind === "int8") return "number | bigint | string";
    if (kind.split("|").every((part) => part === "timestamp" || part === "timestamptz" || part === "date")) return "string";
  }
  // A SQLite driver binds a number for an INTEGER. A BOOLEAN column has NUMERIC affinity, so a
  // parameter written to or compared with one takes what any NUMERIC column's does, the truth value
  // the column returns among them, which the run time binds as 1 or 0. A structured parameter's
  // member takes no text, which its cast would read as the number it begins with (src/rows.ts).
  // A BIGINT, INT8 or UNSIGNED BIG INT column comes back as a bigint, which its parameter takes.
  if (dialect === "sqlite") {
    if (kind === "int") return "number";
    if (kind === "int8") return "number | bigint";
    if (kind === "int|float|text" || (kind === "bool" && !inRow)) return "number | string | boolean";
    if (kind === "bool") return "boolean | number";
  }
  // A MySQL TINYINT(1) or BIT(1) column returns a truth value, which its parameter takes beside the integer it stores.
  if (dialect === "mysql" && kind === "bool" && t.kind !== "boolean") return "boolean | number";
  // Every driver binds a Uint8Array (a Buffer is one) for a binary value, mariadb and Neon's
  // neon() before 0.10 once `execute` has converted it, and a digit string for a decimal.
  if (kind === "bytes") return "Uint8Array";
  if (kind === "decimal" && dialect !== "sqlite") return "string";
  if (t.kind === "array") {
    // An array of row values whose fields are not known comes back as the text Postgres prints,
    // which the parameter takes back beside an array of each row's own text.
    if (dialect === "postgres" && kind === "text" && bareName(t.element.type) === "record") return "string | string[]";
    if (kind.endsWith("[]")) {
      const inner = inRow && t.element.type.kind !== "never" ? orNull(renderParamType(t.element.type, dialect, inRow, undefined, codecs)) : renderParamType(t.element.type, dialect, false, undefined, codecs);
      const element = elementKey === undefined ? inner : idType(inner, elementKey);
      if (nestsAnyDeep(t) && element !== "never") return `NestedArray<${element}>`;
      return elementKey === undefined && /[|&]/.test(element) ? `(${element})[]` : `${element}[]`;
    }
  }
  return renderType(t, dialect, codecs);
}

/** A value's type as an ID of `key`, a type reference no union needs parentheses around. */
export function idType(type: string, key: string): string {
  return `Id<${type}, ${JSON.stringify(key)}>`;
}
