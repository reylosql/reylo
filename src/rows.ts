// Structured parameters at run time (wiki/structured-params.md): the value of a `:events::rows(…)`
// or `:user::row(…)` parameter is checked against its column list before the statement runs, and
// written as the JSON the statement reads. A key a row leaves out takes its column's default: on
// Postgres and SQLite the statement holds each such default, copied from the catalog, so it is one
// text whatever keys the rows give; on MySQL an insert's column lists are
// written again without the keys a call leaves out, so every row of a call gives the same keys.
// A value the database would round, truncate or read in a zone nobody chose is refused, and none is
// changed but a time finer than its member's type, which is cut to it (src/checks.ts).
import type { Check } from "./checks.ts";
import { namedFields, type EngineType, type JsonSchema } from "./engine-type.ts";
import type { Marks } from "./definition.ts";
import { describe, given, ParameterError, RawJson as Raw, writeJson } from "./values.ts";

type Dialect = "postgres" | "mysql" | "sqlite" | "clickhouse" | "sqlserver";
/** A structured parameter's column list as written, by member, beside its type's fields. */
export type Members = readonly { readonly written: string; readonly schema?: JsonSchema }[];
/** One member: its field of the parameter's record and the type its column list writes. */
export type RowField = { name: string; type: EngineType; written: string; nullable: boolean; optional: boolean; schema?: JsonSchema };
/** A structured parameter: one row (`one`, a record) or an array of them, and its members. */
export type RowsType = { one: boolean; fields: RowField[] };

/** A structured parameter's rows from its type, a record or an array of records, and its members as written. */
export function rowsOf(type: EngineType, members: Members): RowsType {
  const record = type.kind === "struct" ? type : type.kind === "array" && type.element.type.kind === "struct" ? type.element.type : undefined;
  const fields = (record ? namedFields(record) : []).map((f, k) => ({ name: f.name, type: f.type, written: members[k]?.written ?? "", nullable: f.nullable === true, optional: f.optional === true, ...(members[k]?.schema === undefined ? {} : { schema: members[k]!.schema }) }));
  return { one: type.kind === "struct", fields };
}

/** One comma-separated list of an insert's expansion, as UTF-16 offsets into the module's `text`: an entry per member, in the column list's order. */
export type StructuredList = { readonly start: number; readonly end: number; readonly entries: readonly string[] };
/** A structured parameter in insert position and the lists the run time writes again for the keys a call carries. */
export type Structured = { readonly name: string; readonly lists: readonly StructuredList[] };

/**
 * Checks a structured parameter's value against its column list, and gives the value to bind:
 * on Postgres the JSON value, which the run time binds as it binds every JSON parameter, and on
 * MySQL and SQLite its JSON text. `inserted` is a parameter whose rows a MySQL insert writes, whose
 * lists the run time writes again, so its keys are the same in every row; `present` is the keys
 * they carry. `checks` are the members', in their order.
 */
export function prepareRows(name: string, type: RowsType, value: unknown, dialect: Dialect, inserted: boolean, checks: readonly Check[]): { value: unknown; present: ReadonlySet<string> } {
  const fail = (message: string): never => {
    throw new ParameterError(`Parameter "${name}": ${message}`);
  };
  if (value === undefined || value === null) fail(type.one ? "pass one object, whose keys the column list names." : "pass an array of objects, whose keys the column list names; an empty array inserts nothing.");
  const rows = type.one ? [value] : Array.isArray(value) ? value : fail(`pass an array of objects, one per row; got ${describe(value)}.`);
  const known = new Map(type.fields.map((f) => [f.name, f]));
  let present: Set<string> | undefined;
  let first = -1;
  const out: Record<string, unknown>[] = [];
  rows.forEach((row: unknown, i: number) => {
    const where = type.one ? "" : `row ${i + 1}: `;
    if (row === null || typeof row !== "object" || Array.isArray(row) || row instanceof Date) fail(`${where}each row is an object whose keys the column list names; got ${describe(row)}.`);
    const r = row as Record<string, unknown>;
    for (const key of Object.keys(r)) {
      if (!known.has(key) && r[key] !== undefined) fail(`${where}the column list names no key "${key}" (it names ${type.fields.map((f) => `"${f.name}"`).join(", ")}).`);
    }
    const written: Record<string, unknown> = {};
    // Assigned where no object has the name, and defined where every object has it: an assignment
    // to `__proto__` would set the row's prototype, and one to a name an app put on
    // Object.prototype would run its setter or fail, writing no key either way.
    const put = (name: string, value: unknown) => {
      if (name in written) Object.defineProperty(written, name, { value, writable: true, enumerable: true, configurable: true });
      else written[name] = value;
    };
    for (const [k, f] of type.fields.entries()) {
      const v = given(r, f.name);
      if (v === undefined) {
        if (!f.optional) fail(`${where}"${f.name}" is ${f.written} not null, and the row leaves it out.`);
        continue;
      }
      if (v === null) {
        if (!f.nullable) fail(`${where}"${f.name}" is ${f.written} not null, and the row gives null${f.optional ? `; leave the key out for the column's default` : ""}.`);
        put(f.name, null);
        continue;
      }
      const at = (message: string) => fail(`${where}"${f.name}" ${message}`);
      put(f.name, jsonMember(f, checks[k]!(f.type, f.written, v, dialect, at, f.schema), dialect, at));
    }
    // One statement inserts every row of a call, so on MySQL, which copies no default, its column
    // list is the same for each: a key one row leaves out and another gives cannot have its
    // default in one and its value in the other. A row's keys are the members it wrote.
    if (inserted) {
      if (present === undefined) {
        present = new Set(type.fields.filter((f) => Object.hasOwn(written, f.name)).map((f) => f.name));
        first = i;
      } else {
        const differ = type.fields.find((f) => present!.has(f.name) !== Object.hasOwn(written, f.name));
        if (differ) {
          const gives = Object.hasOwn(written, differ.name);
          fail(`row ${i + 1} ${gives ? "gives" : "leaves out"} "${differ.name}", which row ${first + 1} ${gives ? "leaves out" : "gives"}. Every row of one call gives the same keys, since one insert writes them all and a key left out takes its column's default: give "${differ.name}" in every row, or in none.`);
        }
      }
    }
    out.push(written);
  });
  const keys = present ?? new Set(type.fields.map((f) => f.name));
  if (inserted && !type.fields.some((f) => keys.has(f.name))) fail("every key is left out, so the insert would name no column; give one at least.");
  const shaped = type.one ? out[0] : out;
  return { value: dialect === "postgres" ? shaped : writeJson(shaped, dialect, fail), present: keys };
}

/**
 * A JSON member's value as a JSON parameter of its own is written (src/values.ts, `writeJson`),
 * where the rows go to the database as JSON text: it reads a value's `toJSON()` (a Date's) with
 * the key a value alone has, and leaves out a key whose value is undefined. Postgres takes the rows
 * as they are, and writes them so, but for a value written as another, which may be JSON's null: a
 * member that takes no null has no such value, and the database would read SQL's NULL there.
 */
function jsonMember(f: RowField, v: unknown, dialect: Dialect, fail: (message: string) => never): unknown {
  // MySQL's JSON reader gives a neighbor of one double in ten of 16 digits or more, and the right one of its text.
  if (dialect === "mysql" && typeof v === "number" && (f.type.kind === "float" || f.type.kind === "decimal")) return String(v);
  if (!rewritten(v) && (f.type.kind !== "json" || dialect === "postgres")) return v;
  const text = writeJson(v, dialect, fail) ?? fail(`is ${f.written}, which holds a JSON value, and its toJSON() gives none.`);
  if (text === "null" && !f.nullable) fail(`is ${f.written} not null, and its value is written as JSON's null${f.optional ? "; leave the key out for the column's default" : ""}.`);
  return new Raw(text);
}

/** Whether JSON.stringify may write `v` as null: a null a schema's check read, what a `toJSON()` gives (an invalid Date's is null), or the text JSON.rawJSON holds. */
const rewritten = (v: unknown): boolean => v === null || typeof (v as { toJSON?: unknown }).toJSON === "function" || (JSON as { isRawJSON?: (v: unknown) => boolean }).isRawJSON?.(v) === true;

/**
 * The statement with each list of a structured parameter written again for the keys present
 * (MySQL): an entry stays when its key is required or present. A list holds no placeholder, so
 * each placeholder's mark after one moves by what the list lost.
 */
export function variant(text: string, marks: Marks | undefined, structured: Structured, fields: readonly RowField[], present: ReadonlySet<string>): { text: string; marks: Marks | undefined } {
  const lists = [...structured.lists].sort((a, b) => b.start - a.start);
  let out = text;
  const moves: (readonly [end: number, by: number])[] = [];
  for (const list of lists) {
    const kept = list.entries
      .filter((_, k) => {
        const f = fields[k];
        return f === undefined || !f.optional || present.has(f.name);
      })
      .join(", ");
    out = out.slice(0, list.start) + kept + out.slice(list.end);
    moves.push([list.end, kept.length - (list.end - list.start)]);
  }
  const moved = (at: number) => at + moves.reduce((by, [end, n]) => (at >= end ? by + n : by), 0);
  return { text: out, marks: marks?.map(([start, end]) => [moved(start), moved(end)] as const) };
}
