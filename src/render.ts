// The engine's type model as TypeScript text. Reylo gives every value it returns its type itself,
// on every driver (src/values.ts): one representation per SQL type, so
// a column's type is its kind's, from the same table the run time decodes with. A document a
// statement builds is the JSON of the values written into it, each of them the type and the value a
// column of its type is (`described`). Any other JSON value is the JSON itself: the values the JSON
// Schema of a CHECK admits, where a decimal, a 64-bit integer, or a date or a time its `format` names
// is read as a column of one is, or, where nothing constrains a `json` or `jsonb` value, any JSON
// value: `Json`, which the generated module imports from `reylo`.
import { CODEC_TYPE, isMoment, leafCodec, planOf, TEMPORAL_CODECS, textCodec, type Codec, type Codecs } from "./codecs.ts";
import { admitsArray, asList, bareName, isFalseSchema, isMysqlSet, namedFields, nestsAnyDeep, schemaOf, type EngineType, type JsonSchema } from "./engine-type.ts";
import { columnKind, geometric, isColumn, isDecimal, isRowKind, isText, kindType as typeOfKind, NON_FINITE_TEXT, partsOf, RANGE_BOUNDS, type Dialect, type JsonColumn, type JsonDecimal, type JsonNumbers, type JsonText } from "./values.ts";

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
    // A document a statement built: each value in it as a column of its type is.
    case "json_encoded": {
      const type = schemaType(described(t.value.type, readsOf(dialect, codecs)), false, false, jsonNumbers(t, dialect, codecs));
      return t.value.nullable ? orNull(type) : type;
    }
    // Any other JSON value: the JSON a CHECK's schema admits, or any.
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
    case "json_encoded":
      return schemaNumbers(described(t.value.type, readsOf(dialect, codecs)), readsOf(dialect, codecs));
    case "json":
      return dialect === "clickhouse" || t.schema === undefined ? undefined : schemaNumbers(schemaOf(t), readsOf(dialect, codecs));
    default:
      return undefined;
  }
}

const readsOf = (dialect: Dialect, codecs: Codecs): Reads => ({ dialect, decimal: jsonDecimal(dialect, codecs), codecs });

/** On the member that describes a value inside a document a statement built, what the value is as a column. */
const LEAF = Symbol("leaf");
/** On an array Postgres wrote from an array of its own, which has as many levels as its value: `flat` where the project holds it to its type's one, `deep` where it lets it nest. */
const LEVELS = Symbol("levels");

/**
 * A value inside a document a statement built, of one JSON type, as a column of its type is: its
 * TypeScript type, and what makes the JSON that column's value: `reads`, none where it already is,
 * for a decimal or a 64-bit integer how a number there is read (`leafNumbers`). `fraction` where a
 * number may be no integer, and `wordless` where no text of its type spells a decimal's NaN.
 */
type Leaf = { readonly ts: string; readonly reads?: JsonText | JsonColumn | "integer" | "unsigned"; readonly decimal?: true; readonly wide?: true; readonly fraction?: true; readonly wordless?: true };

/** A GeoJSON geometry, as PostGIS and MySQL write one inside a document. */
const GEOJSON = { type: "object", properties: { type: { type: "string" }, coordinates: {}, geometries: {}, bbox: {}, crs: {} }, required: ["type"], additionalProperties: false };

/**
 * The JSON a value of `t` is inside a document its database built, as a schema whose every scalar
 * carries what a column of its type is (`Leaf`), so that a place several types may stand at is read
 * as one of a stored document is (`placeNumbers`).
 */
function described(t: EngineType, reads: Reads): unknown {
  const { dialect } = reads, label = "label" in t ? t.label : undefined;
  const slot = (s: { readonly type: EngineType; readonly nullable?: boolean }) => (s.nullable ? { anyOf: [described(s.type, reads), { type: "null" }] } : described(s.type, reads));
  switch (t.kind) {
    case "json":
      return schemaOf(t) ?? {};
    case "unknown":
      return {};
    case "never":
      return false;
    case "null":
      return { type: "null" };
    case "union":
      if (label === undefined) return { anyOf: t.members.map((m) => described(m, reads)) };
      break;
    case "tuple":
      return { type: "array", prefixItems: [...t.elements, ...(t.optional_elements ?? [])].map(slot), items: t.rest ? slot(t.rest) : false, minItems: t.elements.length };
    case "array":
      // A list the statement builds, or an array of Postgres's own; any other a database names is text there.
      if (label === undefined) return { type: "array", items: slot(t.element) };
      if (dialect === "postgres" && bareName(t).startsWith("_")) return { type: "array", items: slot(t.element), [LEVELS]: nestsAnyDeep(t) ? "deep" : "flat" };
      break;
    case "struct": {
      if (label !== undefined && geometric(t) !== undefined) break;
      const fields = lastOfEachName(namedFields(t));
      return { type: "object", properties: Object.fromEntries(fields.map((f) => [f.name, slot(f)])), required: fields.filter((f) => !f.optional).map((f) => f.name), additionalProperties: t.extra ? slot(t.extra) : false };
    }
    case "map": {
      const map = { type: "object", additionalProperties: slot(t.value) };
      // An hstore is the object its column is, whose type is a client's own.
      return label === undefined ? map : { ...map, additionalProperties: { type: ["string", "null"] }, [LEAF]: { ts: renderType(t, dialect, reads.codecs) } satisfies Leaf };
    }
  }
  return scalar(t, reads);
}

/** A scalar's schema inside a document (`described`): the JSON its database writes for one, each JSON type it may be a member of its own. */
function scalar(t: EngineType, reads: Reads): unknown {
  const { dialect, codecs } = reads, ts = renderType(t, dialect, codecs), kind = columnKind(t, dialect);
  const list = t.kind === "enum" ? t : t.kind === "literal" ? asList(t) : undefined, of = list?.type ?? t;
  const leaf = (type: string, more: Omit<Leaf, "ts"> = {}, values?: unknown[]) => ({ type, ...(values && { enum: values }), [LEAF]: { ts, ...more } satisfies Leaf });
  const listed = <T>(read: (text: string) => T) => list?.values.map((v) => read(v.value));
  // A truth value MySQL and SQLite write as its number.
  const truth = () => leaf("integer", { reads: { column: "bool", of: "number" } }, listed((v) => Number(v === "true" || v === "1")));
  const nonFinite = (f: { readonly nan?: boolean; readonly infinity?: boolean }, more: Omit<Leaf, "ts">) => {
    const texts = NON_FINITE_TEXT.filter((text) => dialect === "postgres" && (text === "NaN" ? f.nan : f.infinity));
    return texts.length ? [{ enum: texts, [LEAF]: { ts, ...more } satisfies Leaf }] : [];
  };
  switch (of.kind) {
    case "boolean":
      return dialect === "mysql" ? { anyOf: [leaf("boolean", {}, listed((v) => v === "true")), truth()] } : dialect === "sqlite" ? truth() : leaf("boolean", {}, listed((v) => v === "true"));
    case "integer":
      if (kind === "bool") return truth();
      // An oid is its text.
      if (dialect === "postgres" && bareName(of) === "oid") return leaf("string", { reads: { column: kind } });
      return kind === "int8" ? leaf("integer", { wide: true, reads: of.unsigned ? "unsigned" : "integer" }, listed(Number)) : leaf("integer", dialect === "sqlite" ? { reads: "integer" } : {}, listed(Number));
    case "float":
      return { anyOf: [leaf("number", { fraction: true }, listed(Number)), ...nonFinite(of, { reads: { column: "float" } })] };
    case "decimal":
      return reads.decimal === undefined ? leaf("number", { fraction: true }) : { anyOf: [leaf("number", { decimal: true }), ...nonFinite(of, { decimal: true })] };
    // A SQLite column, by what a client reads its declared type as: a REAL it could not store as an INTEGER stays a number.
    case "union":
      if (dialect !== "sqlite") break;
      // A table that isn't STRICT stores the text 'true' in a BOOLEAN column as text.
      if (kind === "bool") return { anyOf: [truth(), leaf("string", { reads: { column: kind } })] };
      if (kind === "int8") return leaf("number", { wide: true, reads: "integer" });
      if (kind === "float") return leaf("number", { fraction: true });
      if (kind === "int") return leaf("number", { reads: "integer" });
      if (kind !== "text") return { anyOf: [{ type: "number", [LEAF]: { ts: "number", reads: "integer" } satisfies Leaf }, { type: "string", [LEAF]: { ts: "string" } satisfies Leaf }] };
      break;
    // PostGIS and MySQL write a geometry as GeoJSON, which only a codec's column is too; a geography is its text.
    case "geometry": {
      if (dialect === "postgres" && bareName(of) !== "geometry") break;
      const codec = planOf(of, dialect, codecs);
      if (codec === undefined) return GEOJSON;
      // MySQL's GeoJSON names no SRID, so only a column that declares one says it.
      if (dialect === "mysql" && of.srid === undefined) return { type: "object", [LEAF]: { ts: ts.replace(/ & \{ srid: number \}$/, "") } satisfies Leaf };
      return leaf("object", { reads: { column: kind, codec, of: "object" } });
    }
  }
  const at = textOf(of, kind, reads);
  return leaf("string", { ...(at && { reads: at }), ...(WORDLESS.has(of.kind) && { wordless: true }) }, of.kind === "string" ? listed((v) => v) : undefined);
}

/** The kinds no text of which spells NaN or an infinity as Postgres writes a decimal's. */
const WORDLESS: ReadonlySet<string> = new Set(["uuid", "date", "time", "datetime", "instant", "zoned_datetime", "duration"]);

/** What makes the text a database writes inside a document for a value of `t`, of the kind `column`, that column's value: a Temporal codec by itself, or the column's own reader and its codecs. None where the text is the value. */
function textOf(t: EngineType, column: string, { dialect, codecs }: Reads): JsonText | JsonColumn | undefined {
  const codec = planOf(t, dialect, codecs);
  if (typeof codec === "string" && TEMPORAL_CODECS.has(codec)) return codec as JsonText;
  const moment = MOMENTS[dialect]?.[t.kind];
  if (moment !== undefined) {
    const digits = digitsOf((t as { readonly tick?: string }).tick);
    return digits === 0 && dialect === "sqlserver" && t.kind !== "zoned_datetime" ? undefined : { column: moment, ...(digits && { digits }) };
  }
  // Only Postgres writes a date in a style of its own.
  if (codec === undefined && (column === "text" || (column === "date" && dialect !== "postgres"))) return undefined;
  return { column, ...(codec === undefined ? {} : { codec }) };
}

/**
 * The reader of the text a database writes for a time of each kind, where it isn't the column's: MySQL
 * always writes six digits of a second, and SQL Server leaves out a fraction of zeros and writes a zero offset as `Z`.
 */
const MOMENTS: Partial<Readonly<Record<Dialect, Partial<Readonly<Record<EngineType["kind"], string>>>>>> = {
  mysql: { datetime: "timestamp", instant: "timestamp", duration: "time" },
  sqlserver: { datetime: "timestamp", time: "time", zoned_datetime: "timestamptz" },
};

/** The digits of a second a type keeps, from its tick: 3 of `1/1000` and of SQL Server's `1/300`, none of a second's or a minute's. */
const digitsOf = (tick: string | undefined): number => (tick === "1/300" ? 3 : (/^1\/1(0+)$/.exec(tick ?? "")?.[1]?.length ?? 0));

/** Whether no text a member describes spells NaN's or an infinity's text: a UUID, an address, a date or a time, whose infinity Postgres writes in lower case. Another type's text may, as an `ltree`'s label does. */
const isWordless = (m: Member) => m[LEAF]?.wordless ?? (typeof m.format === "string" && (["uuid", "email", "time"].includes(m.format) || isMoment(m.format)));

/** Whether a bound is written, and is one up to which a double holds every integer. */
const safe = (n: unknown) => typeof n === "number" && Math.abs(n) <= Number.MAX_SAFE_INTEGER;

/**
 * Where JSON a schema describes holds what the run time reads ([`jsonNumbers`]): a 64-bit integer, a
 * number that may be an integer past 2^53 - 1, as every other integer may but those its bounds hold
 * within it, a decimal and a date's or a time's text, which its `format` says, read as `reads` says,
 * and on Postgres an array whose
 * items hold no array, in a document that isn't one another of its alternatives describes: a plan
 * carries that schema as the JSON it is.
 */
function schemaNumbers(schema: unknown, reads: Reads): JsonNumbers | undefined {
  const nests = { found: false };
  const at = placeNumbers([membersOf(schema)], { ...reads, repeated: 0, nests });
  return at && nests.found ? { either: partsOf(at), nested: [JSON.parse(JSON.stringify(schema)) as JsonSchema] } : at;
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
type Member = Record<string, unknown> & { readonly [LEAF]?: Leaf; readonly [LEVELS]?: "flat" | "deep" };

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
  // A geometry a codec reads, where every object that may stand there is one.
  const geometry = objects[0]?.[LEAF]?.reads as JsonColumn | undefined;
  const object = geometry !== undefined && objects.every((m) => same(m[LEAF]?.reads as JsonColumn | undefined, geometry)) ? geometry : objects.length ? objectNumbers(objects, of) : undefined;
  return either([leafText(all, of), leafNumbers(values, of), arrays.length ? arrayNumbers(arrays, of) : undefined, object]);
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
  const readings = text.map((m) => (m[LEAF] === undefined ? textCodec(m.format, dialect, codecs) : m[LEAF].decimal ? undefined : (m[LEAF].reads as JsonText | JsonColumn | undefined)));
  return readings.every((at) => same(at, readings[0])) && !(input && isColumn(readings[0])) ? readings[0] : undefined;
}

/** Whether a member describes a 64-bit integer, by its format: on SQLite a number too, which a column declared one may store. */
const isWideInteger = (m: Member) => m[LEAF]?.wide ?? ((m.format === "int64" || m.format === "uint64") && kindsOf(m).some((kind) => kind === "integer" || kind === "number"));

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
  // A truth value written as a number, where every number there is one: a 1 that may be a count is that.
  const truths = values.flat().filter((m) => mayBe(m, "integer") || mayBe(m, "number") || literalsOf(m)?.some((v) => typeof v === "number")).map((m) => (isColumn(m[LEAF]?.reads) ? m[LEAF].reads : undefined));
  if (truths[0] !== undefined && truths.every((at) => same(at, truths[0]))) return truths[0];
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
  const kinds = kindsOf(m), listed = literalsOf(m), leaf = m[LEAF];
  if (decimal !== undefined && isDecimalSchema(m)) return decimal;
  if (leaf !== undefined) return leaf.reads === "integer" || leaf.reads === "unsigned" ? leaf.reads : undefined;
  if (isWideInteger(m)) return m.format === "uint64" ? "unsigned" : "integer";
  // An integer beside a number is read as that number, which a double is.
  if (kinds.includes("integer") && !kinds.includes("number")) {
    // One of no width is a CHECK's, which jsonb keeps at any size, and MySQL to 64 bits.
    return safe(m.minimum) && safe(m.maximum) ? undefined : dialect === "mysql" ? "unsigned" : "unbounded";
  }
  // A CHECK's list has no type beside it, and a number in one past 64 bits is taken for a float.
  return !kinds.length && listed?.some((v) => typeof v === "number" && !safe(v) && Math.abs(v) <= 2 ** 64) ? "unsigned" : undefined;
}

/** Whether text one alternative holds may be what Postgres writes for a decimal's NaN or infinities, which a decimal codec takes; a float's own, beside its number, is read as that number is. */
function holdsNonFiniteText(members: readonly Member[]): boolean {
  const float = members.some((m) => kindsOf(m).includes("number"));
  return members.some((m) => (literalsOf(m)?.some(isNonFiniteText) ? !float || !literalsOf(m)!.every(isNonFiniteText) : literalsOf(m) === undefined && kindsOf(m).includes("string") && !isWordless(m)));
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
 * than its items, but one Postgres wrote from a Postgres array may (`LEVELS`), since Postgres holds no
 * array to the dimensions its type has. Where the project lets such an array nest, its items are read
 * at any depth (`deep`); else one whose items hold no array is held to one level (`flat`).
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
  const deep = arrays.some((m) => m[LEVELS] === "deep"), flat = !deep && arrays.some((m) => m[LEVELS] === "flat" && isTyped(m.items) && !holding.includes(m));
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
 * The TypeScript type of a JSON value a schema describes: what a statement wrote into a document
 * (`described`), or, by the engine's canonical JSON Schema, the values a CHECK's schema admits
 * (engine/core/src/schema_type.rs) or a typed JSON parameter's or a `json('…')` member's, where a schema that says nothing more is any JSON value, `Json`. An object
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
  const own = asColumn(m, at);
  if (own !== undefined) return own;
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

/** What a plan reads text by at one place. */
const textAt = (at: JsonNumbers | undefined) => at && partsOf(at).find(isText);

/** The type of text a codec reads, none where a plan leaves it as it is. Text a column's own reader reads is that column's type (`asColumn`). */
function textType(at: JsonNumbers | undefined): string | undefined {
  const text = textAt(at);
  return typeof text === "string" ? CODEC_TYPE[text] : undefined;
}

/**
 * The type of a value inside a document as its column has it, where the plan reads the value so.
 * Undefined for any other schema, and where another type may stand at the same place and the value
 * is left as the JSON it is.
 */
function asColumn(m: Member, at: JsonNumbers | undefined): string | undefined {
  const leaf = m[LEAF];
  if (leaf === undefined) return undefined;
  const written = (of: "number" | "object") => at && partsOf(at).find((part) => isColumn(part) && part.of === of);
  const kind = kindsOf(m)[0] ?? "string";
  const reads = kind === "boolean"
    || (leaf.decimal ? decimalType(at) !== undefined
      : kind === "string" ? same(leaf.reads, textAt(at))
      : kind === "object" ? same(leaf.reads, written("object"))
      : leaf.wide ? readsBigInt(at)
      : isColumn(leaf.reads) ? same(leaf.reads, written("number"))
      : decimalType(at) === undefined && !readsBigInt(at) && written("number") === undefined);
  return reads ? leaf.ts : undefined;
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
  const m = schema as Member;
  if (m[LEAF] !== undefined) return m[LEAF].decimal === true;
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
      if ((m as Member)[LEVELS] === "deep" && !prefix.length) return `NestedArray<${rest}>`;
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
