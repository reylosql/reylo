// The engine's type model as TypeScript text. Reylo gives every value it returns its type itself,
// on every driver (src/values.ts): one representation per SQL type, so
// a column's type is its kind's, from the same table the run time decodes with. A JSON value is
// the JSON itself, which its JSON Schema describes: of a document a statement builds, the JSON the
// engine found its database writes there, and of one a CHECK holds to a schema, the values that
// admits. A value whose `format` names a decimal, a 64-bit integer, or a date or a time is read as a
// column of its type is, and is that column's type (`Reads`). A `json`
// or `jsonb` value nothing constrains is any JSON value: `Json`, which the generated module imports
// from `reylo`.
import { CODEC_TYPE, isMoment, leafCodec, textCodec, type Codec, type Codecs } from "./codecs.ts";
import { admitsArray, asList, bareName, isFalseSchema, isMysqlSet, namedFields, nestsAnyDeep, schemaNests, schemaOf, type EngineType, type JsonSchema } from "./engine-type.ts";
import { columnKind, isColumn, isDecimal, isMultirangeKind, isRangeKind, isRowKind, isText, kindType as typeOfKind, NON_FINITE_TEXT, partsOf, RANGE_BOUNDS, type Dialect, type JsonColumn, type JsonDecimal, type JsonNumbers, type JsonText } from "./values.ts";

/** GeoJSON's type of each geometry subtype the type descriptor names (@types/geojson). */
const GEOJSON_TYPES: Readonly<Record<string, string>> = { point: "Point", linestring: "LineString", polygon: "Polygon", multipoint: "MultiPoint", multilinestring: "MultiLineString", multipolygon: "MultiPolygon", geometrycollection: "GeometryCollection" };

/** The type a codec gives a value of `t`: its own, for a SET's array an array of its members' type, by `member`, and for a geometry GeoJSON's of its subtype, whose `srid` a parameter (`input`) may leave out. */
function codecType(codec: Codec, t: EngineType, member: (t: EngineType) => string, input = false): string {
  if (codec === "geometry") return `import("geojson").${(t.kind === "geometry" && t.subtype !== undefined && GEOJSON_TYPES[t.subtype]) || "Geometry"} & { srid${input ? "?" : ""}: number }`;
  // A ClickHouse IPv4 or IPv6 is the one or the other.
  if (codec === "inet:ip-address" && t.kind === "string") return `import("ip-address").Address${t.format === "ipv4" ? 4 : 6}`;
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

/** A type no `Json` holds, anywhere in one: a BigInt's, bytes, a typed array, a Temporal value's, a library's class, or the `unknown` of a signature over any; not a key of such a name. */
const BEYOND_JSON = /(?:^|[ (<[.])(?:bigint|unknown|Uint8Array|Float(?:16|32)Array|-?\d+n)(?:$|[ ;,)>\][]|\?[,\]])|\bTemporal\.|import\("/;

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
      return t.schema === undefined ? JSON_TYPE : schemaType(schemaOf(t), false, false, jsonNumbers(t, dialect, codecs));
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
 * every dialect but ClickHouse, a 64-bit integer, a BigInt (`"bigint"`); a number that may be an
 * integer past 2^53 - 1, which JSON.parse may
 * already have rounded and the run time refuses, `"integer"` for one of 64 bits, `"unsigned"` for one
 * never below zero, and `"unbounded"` for one of any size; a decimal, which the run time reads from
 * its text (`jsonDecimal`); a date's or a time's text, where a codec reads it (`textCodec`); on Postgres, each array whose items hold no array, which the run time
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
      return dialect === "clickhouse" || t.schema === undefined ? undefined : schemaNumbers(schemaOf(t), { dialect, decimal: jsonDecimal(dialect, codecs), codecs });
    default:
      return undefined;
  }
}

/** Whether no value of a text format spells NaN's or an infinity's text: a UUID, an address, a date or a time, whose infinity Postgres writes in lower case. Another type's text may, as an `ltree`'s label does. */
const isWordless = (format: unknown) => typeof format === "string" && (["uuid", "email", "time", "postgres-timetz"].includes(format) || isMoment(format));

/** Whether a bound is written, and is one up to which a double holds every integer. */
const safe = (n: unknown) => typeof n === "number" && Math.abs(n) <= Number.MAX_SAFE_INTEGER;

/**
 * Where JSON a schema describes holds what the run time reads ([`jsonNumbers`]): a 64-bit integer, a
 * number that may be an integer past 2^53 - 1, as every other integer may but those its bounds hold
 * within it, a decimal and a date's or a time's text, which its `format` says, read as `reads` says,
 * and on Postgres an array whose
 * items hold no array, in a document that isn't one another of its alternatives describes.
 */
function schemaNumbers(schema: unknown, reads: Reads): JsonNumbers | undefined {
  const nests = { found: false };
  const at = placeNumbers([membersOf(schema)], { ...reads, repeated: 0, nests });
  return at && nests.found ? { either: partsOf(at), nested: [schema as JsonSchema] } : at;
}

/** What a value inside a document of `dialect` is read by: how a decimal is, and the codecs that read a date's or a time's text. A document a program writes (`input`) holds JSON alone, so its text is never a column's own value. */
type Reads = { readonly dialect: Dialect; readonly decimal: JsonDecimal | undefined; readonly codecs: Codecs; readonly input?: true };

/**
 * What the values at a place are read by (`Reads`), how many places above it are ones whose schemas
 * are each read at several places beneath (`repeated`), and whether an array held to one level was
 * found where another alternative's holds arrays (`nests`).
 */
type Place = Reads & { readonly repeated: number; readonly nests: { found: boolean } };

/** A schema that is no union and lists no array or object, one of those a value may be described by (`membersOf`). */
type Member = Record<string, unknown>;

/**
 * The schemas one of which describes a value a schema admits: each alternative of its unions, and
 * each array and object it lists as the schema of that value alone. A schema of any JSON is `{}`.
 */
function membersOf(schema: unknown): Member[] {
  if (isFalseSchema(schema)) return [];
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return [{}];
  const m = schema as Member;
  if (Array.isArray(m.anyOf)) return m.anyOf.flatMap(membersOf);
  const listed = literalsOf(m);
  if (!listed?.some((v) => v !== null && typeof v === "object")) return [m];
  const { enum: _, const: __, ...rest } = m;
  const scalars = listed.filter((v) => v === null || typeof v !== "object");
  return [...(scalars.length ? [{ ...rest, enum: scalars }] : []), ...listed.filter((v) => v !== null && typeof v === "object").map(literalSchema)];
}

/** The values a schema lists, none where it lists none. */
const literalsOf = (m: Member): unknown[] | undefined => (Array.isArray(m.enum) ? m.enum : "const" in m ? [m.const] : undefined);

/** The schema of one array or object: each of its values at its own place, and nothing beside them. */
const literalSchema = (v: unknown): Member => {
  const each = (x: unknown) => ({ enum: [x] });
  return Array.isArray(v) ? { type: "array", prefixItems: v.map(each), items: false } : { type: "object", properties: Object.fromEntries(Object.entries(v as object).map(([key, x]) => [key, each(x)])), additionalProperties: false };
};

/**
 * What a place reads as where a value there is one that any of `values` describes, each the members
 * (`membersOf`) of what one alternative of the document holds there. The run time can't tell which
 * alternative a document is, so every value of a kind at a place is read alike: text (`leafText`), a
 * number (`leafNumbers`), and an array's items and an object's fields by the places they stand at.
 */
function placeNumbers(values: readonly Member[][], of: Place): JsonNumbers | undefined {
  const all = values.flat();
  if (all.every(isAny)) return undefined;
  const arrays = all.filter((m) => mayBe(m, "array")), objects = all.filter((m) => mayBe(m, "object"));
  return either([leafText(all, of), leafNumbers(values, of), arrays.length ? arrayNumbers(arrays, of) : undefined, objects.length ? objectNumbers(objects, of) : undefined]);
}

/** One plan of the readings of several kinds of value (src/values.ts), each once. */
function either(readings: readonly (JsonNumbers | null | undefined)[]): JsonNumbers | undefined {
  const all = readings.flatMap((at) => (at ? partsOf(at) : []));
  const parts = all.length > 1 ? [...new Map(all.map((part) => [JSON.stringify(part), part])).values()] : all;
  return parts.length > 1 ? { either: parts } : parts[0];
}

/** Whether a value a member describes may be any JSON. */
const isAny = (m: Member) => !kindsOf(m).length && literalsOf(m) === undefined;

/** Whether a value a member describes may be of a JSON type. */
const mayBe = (m: Member, kind: string) => isAny(m) || (literalsOf(m) === undefined && kindsOf(m).includes(kind));

/**
 * What the text at one place reads as: by its format, the codec or the column's own reader, where all
 * the text that may stand there is of formats read as one. Text of any other is left as it is, and so
 * is all of it there, since the run time can't tell the two apart.
 */
function leafText(members: readonly Member[], { dialect, codecs, input }: Place): JsonText | JsonColumn | undefined {
  const text = members.filter((m) => isAny(m) || (literalsOf(m)?.some((v) => typeof v === "string") ?? kindsOf(m).includes("string")));
  const readings = text.map((m) => textCodec(m.format, dialect, codecs));
  return readings.every((at) => same(at, readings[0])) && !(input && isColumn(readings[0])) ? readings[0] : undefined;
}

/** Whether a member describes a 64-bit integer, by its format: on SQLite a number too, which a column declared one may store. */
const isWideInteger = (m: Member) => (m.format === "int64" || m.format === "uint64") && kindsOf(m).some((kind) => kind === "integer" || kind === "number");

/** Whether a number a member describes may be no integer: a float is none, whichever whole one is listed. */
const mayBeFraction = (m: Member) => isAny(m) || (kindsOf(m).includes("number") && !isWideInteger(m)) || (literalsOf(m) ?? []).some((v) => typeof v === "number" && !Number.isInteger(v));

/**
 * What the numbers at one place read as, and the text Postgres writes for a decimal's NaN and
 * infinities. Where a 64-bit integer may stand, every number is a BigInt, where all of them are
 * integers. Where a decimal may stand, every number is read as its digits, as Postgres makes a
 * decimal of the two where one `case` gives either. Two values a decimal's reading would change are
 * no decimal: a number in JSON of any type, and under a codec, which reads that text too, the same
 * text where another alternative holds it as its own and not a float's, since a check of another key
 * can tell the two apart. The decimal there is the number JSON gives, refused where that isn't its digits (`"unrounded"`).
 * Integers read apart are read as the widest, which refuses all that each refuses, and so are they
 * beside a number and beside a decimal read as one.
 */
function leafNumbers(values: readonly Member[][], of: Place): JsonNumbers | undefined {
  const leaves = values.map((members) => members.map((m) => leafOf(m, of)));
  const read = leaves.flat();
  const integer = (["unbounded", "unsigned", "integer"] as const).find((at) => read.includes(at));
  if (!read.includes(of.decimal) || of.decimal === undefined) return values.some((members) => members.some(isWideInteger)) && !values.some((members) => members.some(mayBeFraction)) ? "bigint" : integer;
  const another = of.decimal !== "decimal" && values.some((members, i) => !leaves[i]!.includes(of.decimal) && holdsNonFiniteText(members));
  const at = another || values.some((members) => members.some(isAny)) ? "unrounded" : of.decimal;
  return at === "unrounded" || at === "decimal:number" ? either([integer, at]) : at;
}

/** What a number a member describes reads as by itself, a 64-bit integer as the one a number beside it may be. */
function leafOf(m: Member, { dialect, decimal }: Place): JsonNumbers | undefined {
  const kinds = kindsOf(m), listed = literalsOf(m);
  if (decimal !== undefined && isDecimalSchema(m)) return decimal;
  if (isWideInteger(m)) return m.format === "uint64" ? "unsigned" : "integer";
  // An integer beside a number is read as that number, which a double is.
  if (kinds.includes("integer") && !kinds.includes("number")) {
    // SQLite's own INTEGER is of 64 bits, a number as a column of one is.
    if (m.format === "sqlite-integer") return "integer";
    // One of no width is a CHECK's, which jsonb keeps at any size, and MySQL to 64 bits.
    return safe(m.minimum) && safe(m.maximum) ? undefined : dialect === "mysql" ? "unsigned" : "unbounded";
  }
  // A CHECK's list has no type beside it, and a number in one past 64 bits is taken for a float.
  return !kinds.length && listed?.some((v) => typeof v === "number" && !safe(v) && Math.abs(v) <= 2 ** 64) ? "unsigned" : undefined;
}

/** Whether text one alternative holds may be what Postgres writes for a decimal's NaN or infinities, which a decimal codec takes; a float's own, beside its number, is read as that number is. */
function holdsNonFiniteText(members: readonly Member[]): boolean {
  const float = members.some((m) => kindsOf(m).includes("number"));
  return members.some((m) => (literalsOf(m)?.some(isNonFiniteText) ? !float || !literalsOf(m)!.every(isNonFiniteText) : literalsOf(m) === undefined && kindsOf(m).includes("string") && !isWordless(m.format)));
}

/** Whether a value is the text Postgres writes inside a document for a decimal's NaN or infinities. */
const isNonFiniteText = (v: unknown) => typeof v === "string" && NON_FINITE_TEXT.includes(v);

/** Whether a schema of an array's items or an object's other keys says anything of them. */
const isTyped = (schema: unknown) => schema !== null && typeof schema === "object" && !isFalseSchema(schema) && membersOf(schema).some((m) => !isAny(m));

/** How many places in one another may each read a schema at several places. */
const REPEATS = 3;

const same = (a: JsonNumbers | undefined, b: JsonNumbers | undefined) => JSON.stringify(a) === JSON.stringify(b);

/**
 * What the arrays at one place read as: each tuple position, as what every array that may be so
 * long holds there, and the items past them all. An array a statement built holds no deeper array
 * than its items, but one Postgres wrote from a Postgres array may, since Postgres holds no array to
 * the dimensions its type has. Where the project lets such an array nest, its items are read at any
 * depth (`deep`); else on Postgres an array whose items hold no array is held to one (`flat`), but
 * for one that is always empty, which no Postgres array's type is.
 *
 * A list's items are read once for each position a tuple beside it names, so a plan grows as many
 * times at each level of a list of such lists. Past `REPEATS` of them what stands at any position is
 * read as one. So is what stands at any depth where an array that nests is beside
 * another that holds arrays, since an array in them may be a level of the first or an item of the second.
 */
function arrayNumbers(arrays: readonly Member[], of: Place): JsonNumbers | undefined {
  const prefixOf = (m: Member) => (Array.isArray(m.prefixItems) ? (m.prefixItems as unknown[]) : []);
  const places = (m: Member) => [...prefixOf(m), m.items ?? true];
  const holding = arrays.filter((m) => places(m).some(admitsArray));
  const deep = arrays.some(schemaNests), flat = !deep && of.dialect === "postgres" && arrays.some((m) => m.prefixItems === undefined && isTyped(m.items) && !holding.includes(m));
  if (flat && holding.length) of.nests.found = true;
  const width = Math.max(0, ...arrays.map((m) => prefixOf(m).length));
  const repeats = arrays.some((m) => isTyped(m.items) && prefixOf(m).length < width), inside = { ...of, repeated: of.repeated + Number(repeats) };
  let elements: (JsonNumbers | undefined)[] = [], items: JsonNumbers | undefined;
  if (deep && holding.length) {
    const levels = (m: Member): Member[][] => places(m).flatMap((s) => { const held = membersOf(s), more = held.filter((m) => !isAny(m) && mayBe(m, "array")); return [held.filter((m) => !more.includes(m)), ...more.flatMap(levels)]; });
    items = placeNumbers(arrays.flatMap(levels), inside);
  } else if (repeats && of.repeated >= REPEATS) items = placeNumbers(arrays.flatMap((m) => places(m).map(membersOf)), inside);
  else {
    const at = (i: number) => placeNumbers(arrays.map((m) => membersOf(i < prefixOf(m).length ? prefixOf(m)[i] : (m.items ?? true))), inside);
    (elements = Array.from({ length: width }, (_, i) => at(i))), (items = at(width));
    // A position is listed where it reads otherwise than the items, `null` where it reads nothing.
    while (elements.length && same(elements.at(-1), items)) elements.pop();
  }
  if (items === undefined && !elements.length && !flat) return undefined;
  return { items: items ?? false, ...(elements.length ? { elements: elements.map((at) => at ?? null) } : {}), ...(deep ? { deep } : {}), ...(flat ? { flat } : {}) };
}

/**
 * What the objects at one place read as: each key any of them names, as what every object that may
 * hold it holds there, and every other key. An object that admits no key it doesn't name holds none.
 * What an object holds under any other key is read once for each key another names, so past `REPEATS`
 * of those what stands under any key is read as one, as at an array's positions.
 */
function objectNumbers(objects: readonly Member[], of: Place): JsonNumbers | undefined {
  const names = [...new Set(objects.flatMap((m) => Object.keys(propertiesOf(m))))];
  const repeats = objects.some((m) => unnamedOf(m).some(isTyped) && names.some((key) => !Object.hasOwn(propertiesOf(m), key))), inside = { ...of, repeated: of.repeated + Number(repeats) };
  if (repeats && of.repeated >= REPEATS) return objectPlan([], placeNumbers(objects.flatMap((m) => [...Object.values(propertiesOf(m)), ...unnamedOf(m)].map(membersOf)), inside));
  const at = (key?: string) => placeNumbers(objects.map((m) => (key !== undefined && Object.hasOwn(propertiesOf(m), key) ? membersOf(propertiesOf(m)[key]) : unnamedOf(m).flatMap(membersOf))), inside);
  const others = at();
  return objectPlan(names.map((key) => [key, at(key)] as const).filter(([, at]) => !same(at, others)), others);
}

/** An object schema's `properties`, none where it names none. */
const propertiesOf = (m: Member): Record<string, unknown> => (m.properties !== null && typeof m.properties === "object" && !Array.isArray(m.properties) ? (m.properties as Record<string, unknown>) : {});

/** What a value under a key an object schema doesn't name may be: a pattern's, or else `additionalProperties`'s. */
const unnamedOf = (m: Member): unknown[] => [...(m.patternProperties !== null && typeof m.patternProperties === "object" ? Object.values(m.patternProperties) : []), m.additionalProperties ?? true];

/** Whether a schema's types are `kind`, null beside it or not. */
const only = (kinds: string[], kind: string) => kinds.includes(kind) && kinds.every((k) => k === kind || k === "null");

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
 * `at`: what the run time reads at the value's place (`schemaNumbers`), which types the numbers and
 * the text in it. Where it reads a decimal, a number is its digits, or what `js.codecs.decimal` gives
 * it, and so is the text Postgres writes for NaN and the infinities, as a decimal column's is.
 */
export function schemaType(schema: unknown, besideObjects = false, input = false, at?: JsonNumbers): string {
  if (schema === false) return "never";
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return JSON_TYPE;
  const m = schema as Record<string, unknown>;
  if (Array.isArray(m.anyOf)) {
    const shared = besideObjects || objectAlternatives(m) > 1;
    return union(m.anyOf.map((s) => schemaType(s, shared, input, at)));
  }
  if (Array.isArray(m.enum)) return union(m.enum.map((v) => literalType(v, input, at)));
  if (m.not !== undefined) return "never";
  // A parameter's integer, `number | bigint`, holds every number it takes.
  const kinds = kindsOf(m).filter((kind, _, all) => !(input && kind === "number" && all.includes("integer")));
  return kinds.length ? union(kinds.map((kind) => kindType(kind, m, besideObjects, input, at))) : JSON_TYPE;
}

/** The type of a number where a plan reads a decimal: its digits, or what the decimal's codec gives. Undefined where it reads none. */
function decimalType(at: JsonNumbers | undefined): string | undefined {
  const decimal = at && partsOf(at).find(isDecimal);
  return decimal && (decimal === "decimal" ? "string" : CODEC_TYPE[decimal as Codec]);
}

/** Whether a plan reads a number as a BigInt. */
const readsBigInt = (at: JsonNumbers | undefined) => at !== undefined && partsOf(at).includes("bigint");

/** The type of a number that is no literal, as a plan reads it. */
const numberType = (at: JsonNumbers | undefined) => decimalType(at) ?? (readsBigInt(at) ? "bigint" : "number");

/** The type of text a plan reads, none where it leaves it as it is. */
function textType(at: JsonNumbers | undefined): string | undefined {
  const text = at && partsOf(at).find(isText);
  return text && (typeof text === "string" ? CODEC_TYPE[text] : columnType(text));
}

/** The type of a column's own value, by its kind and its codecs, as `renderType` gives the column's: a range's by its bounds', which one codec reads both. */
function columnType({ column, codec }: JsonColumn): string {
  const range = codec !== undefined && typeof codec === "object" && "array" in codec ? codec.array : codec;
  const of = range !== undefined && typeof range === "object" && "fields" in range ? range.fields.lower : range;
  const type = of === undefined ? typeOfKind(column.slice(column.indexOf(":") + 1)) : CODEC_TYPE[of as Codec];
  return isRangeKind(column) ? rangeOf(type) : isMultirangeKind(column) ? `(${rangeOf(type)})[]` : type;
}

/** What a plan reads at an array's position `i`, or past every one it lists; an array in one that nests is read as it is. */
const itemNumbers = (at: JsonNumbers | undefined, i = Infinity): JsonNumbers | undefined => at && either(partsOf(at).flatMap((part) => (typeof part === "string" || !("items" in part) ? [] : i < (part.elements?.length ?? 0) ? [part.elements![i]] : [part.items || undefined, part.deep ? part : undefined])));

/** What a plan reads under an object's `key`, or under any it doesn't name. */
const keyNumbers = (at: JsonNumbers | undefined, key?: string): JsonNumbers | undefined => at && either(partsOf(at).map((part) => {
  if (typeof part === "string" || !("keys" in part)) return undefined;
  const named = part.keys.find(([name]) => name === key);
  return named === undefined ? part.others : named[1];
}));

/** The types of what one schema describes at several places, each as the plan reads it there. */
const typesAt = (schema: unknown, input: boolean, places: (JsonNumbers | undefined)[]) => union(places.map((at) => schemaType(schema, false, input, at)));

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

function kindType(kind: string, m: Record<string, unknown>, besideObjects: boolean, input: boolean, at: JsonNumbers | undefined): string {
  switch (kind) {
    case "string": return textType(at) ?? "string";
    // A parameter's integer takes a BigInt too, written as its digits (src/values.ts, `writeJson`).
    case "integer": return input ? "number | bigint" : numberType(at);
    case "number": return input ? "number" : numberType(at);
    case "boolean": return "boolean";
    case "null": return "null";
    case "array": {
      const prefix = Array.isArray(m.prefixItems) ? m.prefixItems.map((s, i) => schemaType(s, false, input, itemNumbers(at, i))) : [];
      // The items past this array's own positions stand at those another array names, and past them.
      const named = Math.max(prefix.length, ...(at ? partsOf(at).map((part) => (typeof part === "object" && "items" in part ? (part.elements?.length ?? 0) : 0)) : []));
      const rest = m.items === undefined ? JSON_TYPE : typesAt(m.items, input, [...Array.from({ length: named - prefix.length }, (_, i) => itemNumbers(at, prefix.length + i)), itemNumbers(at)]);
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
      const fields = Object.entries(properties).map(([key, value]) => `${ident(key)}${required.includes(key) ? "" : "?"}: ${schemaType(value, false, input, keyNumbers(at, key))}`);
      // A key this object doesn't name may be one another names.
      const otherKeys = at ? partsOf(at).flatMap((part) => (typeof part === "object" && "keys" in part ? part.keys.map(([key]) => key) : [])).filter((key) => !Object.hasOwn(properties, key)) : [];
      const rest = m.additionalProperties === undefined || m.additionalProperties === false ? "never" : typesAt(m.additionalProperties, input, [...otherKeys.map((key) => keyNumbers(at, key)), keyNumbers(at)]);
      const open = m.additionalProperties === undefined || rest === JSON_TYPE;
      const signature = fields.length ? (rest !== "never" && rest !== JSON_TYPE) || (open && besideObjects) : rest !== "never";
      // A field may hold what `Json` doesn't, a parameter's BigInt or a codec's Decimal, so a signature beside one is `unknown`.
      if (signature) fields.push(`[key: string]: ${fields.length ? ([...fields, rest].some((f) => BEYOND_JSON.test(f)) ? "unknown" : `${JSON_TYPE} | undefined`) : rest}`);
      if (fields.length) return `{ ${fields.join("; ")} }`;
      return m.additionalProperties === undefined ? `Record<string, ${JSON_TYPE}>` : "Record<never, never>";
    }
    default: return JSON_TYPE;
  }
}

/** The TypeScript literal type of one JSON value, or where the plan reads a decimal there or gives text a codec, that of one. A parameter (`input`) that is an integer's takes the number too. */
function literalType(v: unknown, input: boolean, at?: JsonNumbers): string {
  if (v === null) return "null";
  if (typeof v === "number" && decimalType(at) === undefined && readsBigInt(at)) return Number.isSafeInteger(v) ? `${input ? `${v} | ` : ""}${BigInt(v)}n` : input ? "number | bigint" : "bigint";
  if (typeof v === "number" || isNonFiniteText(v)) return decimalType(at) ?? JSON.stringify(v);
  if (typeof v === "string") return textType(at) ?? JSON.stringify(v);
  if (typeof v === "boolean") return String(v);
  if (Array.isArray(v)) return `[${v.map((x, i) => literalType(x, input, itemNumbers(at, i))).join(", ")}]`;
  if (typeof v === "object") {
    const entries = Object.entries(v as Record<string, unknown>);
    return entries.length ? `{ ${entries.map(([key, x]) => `${ident(key)}: ${literalType(x, input, keyNumbers(at, key))}`).join("; ")} }` : "Record<never, never>";
  }
  return "unknown";
}

/** Whether a type is literals of `primitive` alone: `"a"` of `string`, `1 | 2` of `number`, `1n` of `bigint`, `true` of `boolean`. */
const literalOf = (part: string, primitive: string) =>
  part.split(" | ").every((p) => (primitive === "string" ? stringLiteral(p) : primitive === "number" ? /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/.test(p) : primitive === "bigint" ? /^-?\d+n$/.test(p) : p === "true" || p === "false"));
const PRIMITIVES = ["string", "number", "bigint", "boolean"];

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
  const real = kept.filter((p) => p !== "never" && !PRIMITIVES.some((primitive) => kept.includes(primitive) && literalOf(p, primitive)));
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
  if (t.kind === "json") return t.schema === undefined ? JSON_INPUT_TYPE : schemaType(schemaOf(t), false, true, schemaNumbers(schemaOf(t), { dialect, decimal: undefined, codecs, input: true }));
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
      // A MySQL VECTOR's floats are never null.
      const inner = inRow && dialect !== "mysql" && t.element.type.kind !== "never" ? orNull(renderParamType(t.element.type, dialect, inRow, undefined, codecs)) : renderParamType(t.element.type, dialect, false, undefined, codecs);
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
