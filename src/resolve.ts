// A query defined by its columns' kinds and its parameters' types, resolved to the data and the
// functions a build step's module names outright (src/statement.ts): the half every database
// shares. Each database's own (src/resolve-*.ts) gives the readers of its columns and the writers
// of its parameters.
import type { Dialect, Inputs, QueryModule } from "./execute.ts";
import { rowOf } from "./row.ts";
import { required, type Param, type Statement, type Write } from "./statement.ts";
import { ParameterError } from "./values.ts";

/** How a database binds a parameter: the writer of its type, none where every driver binds the value as it is, of a JSON document, and of a value given no type. */
export type Writers = { writerOf(input: Inputs[string]): Write | undefined; readonly json: Write; readonly untyped?: Write };

/** A parameter's place among the statement's, with every check its type asks for around the writer of its value. */
function paramOf(q: QueryModule, name: string, { writerOf, json, untyped }: Writers): Param {
  if (q.fixed !== undefined && Object.hasOwn(q.fixed, name)) return [name, 1, q.inputs?.[name] && writerOf(q.inputs[name]!), q.fixed[name]];
  const input = q.inputs?.[name];
  if (input === undefined) return [name, 1, untyped];
  const { type, schema, codec, members, cast } = input;
  const strict = input.nullable === false;
  if (schema !== undefined) {
    const { cloneJson, validate, withDefaults } = q.checks!;
    return [name, 2, (v, _, bound) => {
      if (v === undefined && schema !== null && typeof schema === "object" && "default" in schema) v = cloneJson((schema as { default: unknown }).default);
      if (v === undefined || v === null) return strict ? (v === undefined || validate(schema, null) ? required(name, v) : "null") : null;
      v = withDefaults(schema, v);
      const failure = validate(schema, v);
      if (failure) throw new ParameterError(`Parameter "${name}"${failure.path ? ` at ${failure.path}` : ""} ${failure.message}.`);
      return json(v, name, bound);
    }];
  }
  let write: Write | undefined;
  if (members !== undefined) {
    const structured = q.structured?.find((s) => s.name === name);
    write = (v, _, bound) => {
      const { prepareRows, rowsOf, variant } = q.checks!;
      const rows = rowsOf(type, members);
      const { value, present } = prepareRows(name, rows, v, q.dialect, structured !== undefined);
      // A key every row leaves out takes its column's default: the insert names the columns the rows give.
      if (structured) Object.assign(bound, variant(bound.text, bound.marks, structured, rows.fields, present));
      return q.dialect === "postgres" ? json(value, name, bound) : value;
    };
  } else {
    write = writerOf(input);
    if (cast !== undefined) {
      const inner = write;
      write = (v, _, bound) => {
        q.checks!.checkCast(name, cast, type, v, q.dialect);
        return inner ? inner(v, name, bound) : v;
      };
    }
  }
  if (codec !== undefined) {
    const inner = write;
    write = (v, _, bound) => {
      const coded = q.codecRuntime!.encodePlan(codec, v, name, q.dialect, q.libraries);
      return inner ? inner(coded, name, bound) : coded;
    };
  }
  return [name, !strict || (type.kind === "unknown" && members === undefined) ? 1 : type.kind === "json" ? 2 : 0, write];
}

const COUNT = { none: 0, one: 1, maybeOne: 2, many: undefined } as const;

/** The statement `q` defines but for its columns' readers, run on `drivers`. */
export function resolved<D extends Dialect>(q: QueryModule<D>, drivers: Statement<D>["drivers"], writers: Writers): Statement<D> {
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
      return paramOf(q as QueryModule, name, writers);
    }),
    row: columns && (q.value ? (v) => v[0] : (q.row ?? rowOf(columns.map(([name]) => name)))),
    count: COUNT[q.cardinality ?? "many"],
    ...(q.readOnly ? { readOnly: 1 as const } : {}),
    drivers,
    key: q.key,
    ...(q.ordered ? { ordered: 1 as const } : {}),
    outer: q.outer,
    marks: q.marks,
    codecRuntime: q.codecs && q.codecRuntime,
  };
}
