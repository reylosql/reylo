// The engine's types: the type descriptor format (spec/index.ts), which the engine answers
// every parameter and column with. Apart from the engine's host so that the run time and the
// modules a build writes can name it without Node's types: a structured or a cast parameter is
// checked against its type (`src/rows.ts`).
import type { EnumType, Field, LiteralType, StructType, Type } from "../spec/index.ts";

export type { Alternative, ArrayType, EnumType, Field, IntersectionType, JsonType, LiteralType, Slot, StructType, TableType, TaggedUnionType, TupleType, Type, UnionType } from "../spec/index.ts";

/** A literal as the enum of its one value, by which every reader reads it. */
export function asList(t: LiteralType): EnumType {
  const { value, name, ...rest } = t;
  return { ...rest, kind: "enum", values: [{ value, ...(name === undefined ? {} : { name }) }] };
}

/** A parameter's or a column's type as the engine writes it. */
export type EngineType = Type;

/**
 * A struct's named fields. A database's row, composite or structured parameter names each of
 * its fields, so the engine writes no pattern field, which only a JSON source's object has.
 */
export const namedFields = (t: StructType): Field[] => t.fields.filter((f): f is Field => "name" in f);

/**
 * The engine's canonical JSON Schema of a JSON value: `true`, `false`, `{}`, `type` (one name or a
 * list), `enum`, `anyOf`, an array's `prefixItems`, `items` and `minItems`, and an object's
 * `properties`, `required` and `additionalProperties`, which it always states.
 */
export type JsonSchema = boolean | { readonly [key: string]: unknown };

/**
 * A JSON type's JSON Schema in the engine's canonical form, where it has one: without the
 * `$schema` the type carries it with, and `true` and `false` as themselves, which the engine
 * writes as `{}` and `{ "not": {} }` to carry it (`Type::json_schema_of` in engine/core).
 */
export function schemaOf(t: Type): JsonSchema | undefined {
  if (t.kind !== "json" || t.schema === undefined) return undefined;
  const { $schema: _, ...keywords } = t.schema;
  const keys = Object.keys(keywords);
  if (keys.length === 0) return true;
  if (keys.length === 1 && keys[0] === "not" && isEmptyObject(keywords.not)) return false;
  return keywords;
}

const isEmptyObject = (v: unknown) => v !== null && typeof v === "object" && !Array.isArray(v) && Object.keys(v).length === 0;

/** Whether a JSON Schema admits no value (`false`, `{"not": {}}`, `{"not": true}`, or an `anyOf` of them). */
export function isFalseSchema(schema: unknown): boolean {
  if (schema === false) return true;
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return false;
  const m = schema as Record<string, unknown>;
  if (m.not === true || isEmptyObject(m.not)) return true;
  return Array.isArray(m.anyOf) && m.anyOf.every(isFalseSchema);
}

/** A type's name without the schema that qualifies it: `vector` of `public.vector`, `"Odd"` of `app."Odd"` unquoted. */
export function bareName(t: Type): string {
  const name = "label" in t ? (t.label ?? "") : "";
  const last = /(?:^|\.)("(?:[^"]|"")*"|[^."]*)$/.exec(name)?.[1] ?? name;
  return last.startsWith('"') ? last.slice(1, -1).replaceAll('""', '"') : last;
}

/** Whether a type is a MySQL `SET`: an array of its members, each at most once, which `.run()` returns as a `Set`. */
export function isMysqlSet(t: Type): boolean {
  return t.kind === "array" && t.distinct === true && t.label === "set";
}

/** Whether a type is a MySQL `BIT` of more than one bit (a `BIT(1)` is a truth value): a string of bits, which `.run()` returns as their bytes. */
export function isMysqlBits(t: Type): boolean {
  return t.kind === "array" && t.label === "bit" && t.size?.exact !== 1;
}

/** The members of a union, or the type alone. */
export function membersOf(t: Type): readonly Type[] {
  return t.kind === "union" ? t.members : [t];
}

/** A type with each type directly inside it one `each` makes: an array's element, a struct's fields, what a document was written from. */
function mapInner(t: Type, each: (t: Type) => Type): Type {
  const slot = <S extends { type: Type }>(s: S): S => ({ ...s, type: each(s.type) });
  switch (t.kind) {
    case "enum": case "literal": return { ...t, type: each(t.type) };
    case "array": return { ...t, element: slot(t.element) };
    case "struct": return { ...t, fields: t.fields.map(slot), ...(t.extra && { extra: slot(t.extra) }) };
    case "table": return { ...t, columns: t.columns.map(slot) };
    case "tuple": return { ...t, elements: t.elements.map(slot), ...(t.optional_elements && { optional_elements: t.optional_elements.map(slot) }), ...(t.rest && { rest: slot(t.rest) }) };
    case "union": case "intersection": return { ...t, members: t.members.map(each) };
    case "tagged_union": return { ...t, alternatives: t.alternatives.map(slot) };
    case "map": return { ...t, key: slot(t.key), value: slot(t.value) };
    case "range": case "multirange": return { ...t, subtype: each(t.subtype) as typeof t.subtype };
    case "json_encoded": return { ...t, value: slot(t.value) };
    default: return t;
  }
}

/**
 * A type with each domain it names written as the base type the domain is made from (the
 * analysis's `domains`): what a client decodes a domain's values by, and so what Reylo's
 * representations read, where the format keeps the domain's own name.
 */
export function withBases(t: Type, domains: Readonly<Record<string, string>> | undefined): Type {
  if (domains === undefined || !Object.keys(domains).length) return t;
  const named = "label" in t && t.label !== undefined && domains[t.label] !== undefined ? ({ ...t, label: domains[t.label] } as Type) : t;
  return mapInner(named, (inner) => withBases(inner, domains));
}

/** An analysis's parameters and columns with each domain its types name written as its base type ([`withBases`]). */
export function analysisWithBases<A extends { params: readonly { type: Type }[]; columns: readonly { type: Type }[]; domains?: Readonly<Record<string, string>> }>(analysis: A): A {
  if (analysis.domains === undefined) return analysis;
  return { ...analysis, params: analysis.params.map((p) => ({ ...p, type: withBases(p.type, analysis.domains) })), columns: analysis.columns.map((c) => ({ ...c, type: withBases(c.type, analysis.domains) })) };
}

/** The mark an array takes under `allow_nested_arrays: true` ([`analysisWithNestedArrays`]), which is no part of the format. */
const NESTS = Symbol("nests");

/** Whether an array is one the project lets hold arrays of its elements at any depth. */
export function nestsAnyDeep(t: Type): boolean {
  return (t as { [NESTS]?: true })[NESTS] === true;
}

/** Whether a JSON Schema admits an array at its top, which an array of its items may then hold. */
export function admitsArray(schema: unknown): boolean {
  if (isFalseSchema(schema)) return false;
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return true;
  const m = schema as Record<string, unknown>;
  if (Array.isArray(m.anyOf)) return m.anyOf.some(admitsArray);
  if (Array.isArray(m.enum)) return m.enum.some(Array.isArray);
  const kinds = typeof m.type === "string" ? [m.type] : Array.isArray(m.type) ? m.type : [];
  return !kinds.length || kinds.includes("array");
}

/**
 * A Postgres array type, by its name (`_int4`, `public._mood`), at its innermost level: the one a
 * column holds, which Postgres lets hold any number of dimensions, where the format writes it flat.
 * A level a statement builds over it (`array_agg(tags)`) bears the same name; an element the format
 * structures as an array but Postgres keeps whole (`bit`, `vector`, `lseg`) bears its own, as does a
 * whole array of a domain's (`holdsWholeArrays`).
 */
export function postgresArray(t: Type): boolean {
  return t.kind === "array" && bareName(t).startsWith("_") && (!(t.element.type.kind === "array" && bareName(t.element.type).startsWith("_")) || holdsWholeArrays(t));
}

/**
 * Whether a Postgres array's elements are each a whole array of their own, as an array of a
 * domain over an array type is (`ints[]`, of `create domain ints as int4[]`): with each domain
 * written as its base ([`withBases`]), its element is an array type of another name, where a level
 * a statement builds over an array (`array_agg(tags)`) bears that array's own name. Postgres writes
 * each such element as its own quoted text (`{"{1,2}","{3}"}`), with dimensions of its own.
 */
export function holdsWholeArrays(t: Type): boolean {
  const named = (x: Type) => x.kind === "array" && bareName(x).startsWith("_");
  return t.kind === "array" && named(t.element.type) && bareName(t).startsWith("_") && (t.element.type as { label?: string }).label !== t.label;
}

/**
 * The type with each Postgres array marked to nest. An array of JSON never nests, and a
 * parameter's array of whole arrays keeps one level outside them: the value alone can't tell
 * that level's dimensions from its elements', so `.run()` holds an array of JSON to one
 * (src/values.ts) and a parameter writes each element whole (src/postgres-rare.ts).
 */
function markNesting(t: Type, parameter = false): Type {
  switch (t.kind) {
    case "array": {
      const marked = { ...t, element: { ...t.element, type: markNesting(t.element.type, parameter) } };
      return postgresArray(t) && t.element.type.kind !== "json" && t.element.type.kind !== "json_encoded" && t.element.type.kind !== "never" && !(parameter && holdsWholeArrays(t)) ? Object.assign(marked, { [NESTS]: true }) : marked;
    }
    // Text of its own, whose points no array of the caller's is.
    case "range": case "multirange": return t;
    default: return mapInner(t, (inner) => markNesting(inner, parameter));
  }
}

/**
 * The analysis with each Postgres array typed at any depth in its result and its parameters, as
 * `allow_nested_arrays: true` asks: the format writes arrays flat, and Postgres lets a column's hold
 * any number of dimensions, which a parameter of its type takes back.
 */
export function analysisWithNestedArrays<A extends { columns: readonly { type: Type }[]; params?: readonly { type: Type }[] }>(analysis: A): A {
  const marked = { ...analysis, columns: analysis.columns.map((c) => ({ ...c, type: markNesting(c.type) })) };
  return analysis.params === undefined ? marked : { ...marked, params: analysis.params.map((p) => ({ ...p, type: markNesting(p.type, true) })) };
}
