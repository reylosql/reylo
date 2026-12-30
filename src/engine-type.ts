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

/** The digits a time keeps after its seconds, from its tick: 3 of `1/1000`, none of `1`. Undefined where its step is no such fraction, and for a type with none. */
export function secondDigits(t: Type): number | undefined {
  const { tick } = t as { tick?: string };
  return tick === "1" ? 0 : tick?.startsWith("1/1") ? tick.length - 3 : undefined;
}

/**
 * A time's fraction cut to `digits`, which a database rounds a finer one to, the last moment of a day
 * up to the next. `legacy` is SQL Server's `datetime`, which holds each 300th of a second and names it
 * by its nearest millisecond, .003 or .007, or by its first digits, .0066667.
 */
export function cutFraction(fraction: string, digits: number, legacy?: boolean): string {
  const past = fraction.slice(2);
  return legacy && past ? fraction.slice(0, 2) + (/^6*[7-9]/.test(past) ? 7 : past < "3" ? 0 : 3) : fraction.slice(0, digits) || "0";
}

/** A clock's fraction, after its seconds: those a colon stands before, or the last of 6 digits or 14 with none. */
const CLOCK = /(:\d\d?|(?:^|[T\s])(?:\d{8})?\d{6})\.(\d+)/i;
/** A length of time's, after its seconds alone, never an hour's or a day's: with a colon before them, their unit after, or in a last number of no unit. */
const LENGTH = /(:\d\d?|\d?(?=\.\d+\s*s)|(?:^|\s)[-+]?\d*(?=\.\d+\s*$))\.(\d+)/i;

/** A time's text cut to the step its type keeps; any other type's is as it was, an interval's of minutes or longer too, which Postgres cuts itself. */
export function cutTime(t: Type, text: string): string {
  const { tick } = t as { tick?: string }, legacy = tick === "1/300", digits = legacy ? 3 : secondDigits(t);
  if (tick === "60" && t.kind === "datetime") return text.replace(/(:\d\d):[0-5]\d(?:\.\d+)?/, "$1:00");
  if (digits === undefined) return text;
  // One cut to nothing keeps its point: Postgres reads 1:30.0 as minutes and seconds, and 1:30 as hours and minutes.
  return text.replace(t.kind === "duration" ? LENGTH : CLOCK, (_, whole: string, fraction: string) => `${whole}.${cutFraction(fraction, digits, legacy)}`);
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

/**
 * A type with each domain it names written as the base type the domain is made from (the
 * analysis's `domains`): what a client decodes a domain's values by, and so what Reylo's
 * representations read, where the format keeps the domain's own name.
 */
export function withBases(t: Type, domains: Readonly<Record<string, string>> | undefined): Type {
  if (domains === undefined || !Object.keys(domains).length) return t;
  const named = "label" in t && t.label !== undefined && domains[t.label] !== undefined ? ({ ...t, label: domains[t.label] } as Type) : t;
  const slot = <S extends { type: Type }>(s: S): S => ({ ...s, type: withBases(s.type, domains) });
  switch (named.kind) {
    case "enum": case "literal": return { ...named, type: withBases(named.type, domains) };
    case "array": return { ...named, element: slot(named.element) };
    case "struct": return { ...named, fields: named.fields.map(slot), ...(named.extra && { extra: slot(named.extra) }) };
    case "table": return { ...named, columns: named.columns.map(slot) };
    case "tuple": return { ...named, elements: named.elements.map(slot), ...(named.optional_elements && { optional_elements: named.optional_elements.map(slot) }), ...(named.rest && { rest: slot(named.rest) }) };
    case "union": case "intersection": return { ...named, members: named.members.map((m) => withBases(m, domains)) };
    case "tagged_union": return { ...named, alternatives: named.alternatives.map(slot) };
    case "map": return { ...named, key: slot(named.key), value: slot(named.value) };
    case "range": case "multirange": return { ...named, subtype: withBases(named.subtype, domains) as typeof named.subtype };
    default: return named;
  }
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

/** Whether an array's JSON Schema inside a document is one the project lets hold arrays of its items at any depth. */
export function schemaNests(schema: object): boolean {
  return (schema as { [NESTS]?: true })[NESTS] === true;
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
 * A document's JSON Schema with each array whose items hold no array marked to nest: a Postgres
 * array Postgres wrote there has as many levels as its value, which the schema can't tell from an
 * array a statement built, so under `allow_nested_arrays: true` each may hold its items at any depth.
 */
function markSchemaNesting(schema: unknown): unknown {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return schema;
  const m = schema as Record<string, unknown>;
  const out: Record<string, unknown> = { ...m };
  if (m.properties !== null && typeof m.properties === "object" && !Array.isArray(m.properties)) out.properties = Object.fromEntries(Object.entries(m.properties).map(([key, s]) => [key, markSchemaNesting(s)]));
  for (const key of ["items", "additionalProperties", "not"]) if (key in m) out[key] = markSchemaNesting(m[key]);
  for (const key of ["anyOf", "allOf", "oneOf", "prefixItems"]) if (Array.isArray(m[key])) out[key] = (m[key] as unknown[]).map(markSchemaNesting);
  const kinds = typeof m.type === "string" ? [m.type] : Array.isArray(m.type) ? m.type : [];
  return kinds.includes("array") && m.prefixItems === undefined && m.items !== undefined && !isFalseSchema(m.items) && !admitsArray(m.items) ? Object.assign(out, { [NESTS]: true }) : out;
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
      return postgresArray(t) && t.element.type.kind !== "json" && t.element.type.kind !== "never" && !(parameter && holdsWholeArrays(t)) ? Object.assign(marked, { [NESTS]: true }) : marked;
    }
    case "struct": return { ...t, fields: t.fields.map((f) => ({ ...f, type: markNesting(f.type, parameter) })) };
    // A document a statement builds holds its Postgres arrays as the statement's columns do; a
    // parameter's JSON is the caller's, whose arrays are what it passes.
    case "json": return t.schema === undefined || parameter ? t : { ...t, schema: markSchemaNesting(t.schema) as typeof t.schema };
    default: return t;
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
