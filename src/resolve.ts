// A query defined by its columns' kinds and its parameters' types, resolved to the data and the
// functions a build step's module names outright (src/statement.ts): the half every database
// shares. Each database's own (src/resolve-*.ts) gives the readers of its columns and the writers
// of its parameters.
import { codecRuntime } from "./codecs.ts";
import type { Dialect, Inputs, QueryDefinition } from "./definition.ts";
import { isMysqlSet, type EngineType } from "./engine-type.ts";
import { rowOf } from "./row.ts";
import { castCheckFor, checkFor } from "./checks.ts";
import { formats } from "./json-formats.ts";
import { describes } from "./json-schema.ts";
import { castWriter, codedReader, columnNumbersReader, codedWriter, rowsWriter, schemaWriter, type WrittenRead } from "./pieces.ts";
import { rowsOf } from "./rows.ts";
import type { Param, Read, Statement, Write } from "./statement.ts";
import { columnsOf, readsExactly, type Kind } from "./values.ts";
import { writeNever } from "./writers.ts";

/** How a database binds a parameter: the writer of its type, none where every driver binds the value as it is, of a JSON document, and of a value given no type. */
export type Writers = { writerOf(input: Inputs[string]): Write | undefined; readonly json: Write; readonly untyped?: Write; };

/**
 * A parameter's type as its writer reads it (engine/cli/src/ts_pieces.rs, `written_type`): without the list a
 * column's CHECK gives it or a row's member, which only its declaration shows and nothing checks at run time.
 */
function writtenType(t: EngineType): EngineType {
  if ((t.kind === "enum" || t.kind === "literal") && t.label === undefined) return t.type;
  // A MySQL SET's labels are the type's own, and checked.
  if (t.kind === "array") return isMysqlSet(t) ? t : { ...t, element: { ...t.element, type: writtenType(t.element.type) } };
  return t.kind === "struct" ? { ...t, fields: t.fields.map((f) => ({ ...f, type: writtenType(f.type) })) } : t;
}

/** A parameter's place among the statement's, with every check its type asks for around the writer of its value. */
function paramOf(q: QueryDefinition, name: string, { writerOf, json, untyped }: Writers): Param {
  const input = q.inputs?.[name];
  if (input === undefined) return [name, 1, untyped];
  const { type, schema, codec, members, cast } = input, strict = input.nullable === false;
  if (schema !== undefined) return [name, 2, schemaWriter(json, schema, strict, formats)];
  const plain = writtenType(type);
  let write = members ? rowsWriter(q.dialect, plain, members, rowsOf(plain, members).fields.map((f) => checkFor(f.type, q.dialect, f.schema)), q.dialect === "postgres" ? json : undefined, q.structured?.find((s) => s.name === name)) : type.kind === "never" ? writeNever : writerOf(input);
  if (!members && cast !== undefined) write = castWriter(q.dialect, castCheckFor(cast, plain, q.dialect), cast, plain, write);
  if (codec !== undefined) write = codedWriter(write, codec, q.dialect, q.libraries);
  return [name, !strict || (type.kind === "unknown" && !members) ? 1 : type.kind === "json" ? 2 : 0, write];
}

/** A column's reader with what the project's codecs and its document's numbers put around `read`, its kind's own. `exact` reads a document with its numbers' texts, and `inside` gives the reader of a kind's text in one. */
export function wrapped(q: QueryDefinition, i: number, read: Read | undefined, exact: Read, inside: (kind: Kind) => WrittenRead | undefined = () => undefined): Read | undefined {
  const [name, kind] = q.columns![i]!, plan = q.nonFinite?.[i], codec = q.codecs?.[name];
  if (plan) read = columnNumbersReader(kind === "json" && readsExactly(kind, plan) ? exact : (read ?? ((v) => v)), plan, Object.fromEntries(columnsOf(plan).map((kind) => [kind, inside(kind)])), q.libraries, describes);
  return codec ? codedReader(read, codec, q.libraries) : read;
}

const COUNT = { none: 0, one: 1, maybeOne: 2, many: undefined } as const;

/** The statement `q` defines but for its columns' readers. */
export function resolved<D extends Dialect>(q: QueryDefinition<D>, writers: Writers): Statement<D> {
  const { columns, order = q.params } = q;
  // A name used again is bound at each of its places, with the value of its first.
  const first = new Map<string, number>();
  return {
    dialect: q.dialect,
    sql: q.text ?? q.sql,
    source: q.source,
    ...(q.sqlcommenter ? {} : { bare: 1 as const }),
    params: order.map((name, i) => {
      const at = first.get(name);
      if (at !== undefined) return at;
      first.set(name, i);
      return paramOf(q as QueryDefinition, name, writers);
    }),
    ...(!columns && q.value && { lone: 1 as const }),
    ...(columns && (q.value || new Set(columns.map(([name]) => name)).size < columns.length) && { names: columns.map(([name]) => name) }),
    row: !columns || (!columns.length && q.cardinality === "none") ? undefined : (q.value ? (v) => v[0] : (q.row ?? rowOf(columns.map(([name]) => name)))),
    count: COUNT[q.cardinality ?? "many"],
    ...(q.readOnly ? { readOnly: 1 as const } : {}),
    key: q.key,
    ...(q.ordered ? { ordered: 1 as const } : {}),
    outer: q.outer,
    marks: q.marks,
    codecRuntime,
  };
}
