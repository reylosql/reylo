// A SQLite query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/sqlite-values.ts): what `defineQuery`
// runs, and a module or a file an earlier reylo wrote.
import type { Inputs, QueryModule } from "./execute.ts";
import { membersOf, type EngineType } from "./engine-type.ts";
import { rowOf } from "./row.ts";
import { classReader, readBigInteger, readDocument, readInteger, readText, readTruth, writeBigInteger, writeDocument, writeInteger, writeValue } from "./sqlite-values.ts";
import { required, type Param, type Read, type Statement, type Write } from "./statement.ts";
import { exactJson, holdsDecimal, numbersInJson, ParameterError, type Kind } from "./values.ts";
import { checkBinary, checkTime } from "./value-checks.ts";

type Module = QueryModule<"sqlite">;

const READERS: Readonly<Record<Kind, Read>> = { int: readInteger, int8: readBigInteger, text: readText, bool: readTruth, json: readDocument };

/** A column's reader. */
function readerOf(q: Module, i: number): Read {
  const [name, kind] = q.columns![i]!;
  let read = READERS[kind] ?? classReader(kind);
  const plan = q.nonFinite?.[i];
  if (plan) {
    const parse = kind === "json" && holdsDecimal(plan) ? ((v, column) => (typeof v === "string" ? exactJson(v) : readDocument(v, column))) as Read : read;
    read = (v, column, exact) => numbersInJson(parse(v, column, exact), plan, column, (codec, text) => q.codecRuntime!.decodePlan(codec as never, text, column, q.libraries));
  }
  const codec = q.codecs?.[name];
  if (codec === undefined) return read;
  const inner = read;
  return (v, column, exact) => q.codecRuntime!.decodePlan(codec, inner(v, column, exact), column, q.libraries);
}

/** Whether every value a type holds that JavaScript gives as a number is a whole one. */
function integersOnly(type: EngineType): boolean {
  let integer = false;
  for (const member of membersOf(type)) {
    const t = member.kind === "literal" || member.kind === "enum" ? member.type : member;
    if (t.kind === "integer" || t.kind === "boolean") integer = true;
    else if (t.kind !== "string" && t.kind !== "bytes" && t.kind !== "null") return false;
  }
  return integer;
}

/** The writer of a value of a parameter's type, held to what its kind takes. */
function writerOf(input: Inputs[string]): Write {
  if (input.type.kind === "json") return writeDocument;
  const kind = input.kind!;
  const write = kind === "int8" ? writeBigInteger : integersOnly(input.type) ? writeInteger : writeValue;
  const checks = [/\b(?:timestamptz|timestamp|date)\b/.test(kind) && checkTime, /\bbytes\b/.test(kind) && checkBinary].filter((check) => check !== false);
  return !checks.length
    ? write
    : (v, name, bound) => {
        for (const check of checks) check(kind, name, v);
        return write(v, name, bound);
      };
}

function paramOf(q: Module, name: string): Param {
  if (q.fixed !== undefined && Object.hasOwn(q.fixed, name)) return [name, 1, q.inputs?.[name] && writerOf(q.inputs[name]!), q.fixed[name]];
  const input = q.inputs?.[name];
  // A query defined by hand without its parameters' types binds each value as it is given.
  if (input === undefined) return [name, 1, (v, n, b) => (typeof v === "boolean" ? v : writeValue(v, n, b))];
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
      return writeDocument(v, name, bound);
    }];
  }
  let write = writerOf(input);
  if (members !== undefined) {
    const structured = q.structured?.find((s) => s.name === name);
    write = (v, _, bound) => {
      const { prepareRows, rowsOf, variant } = q.checks!;
      const rows = rowsOf(type, members);
      const { value, present } = prepareRows(name, rows, v, "sqlite", structured !== undefined);
      // A key every row leaves out takes its column's default: the insert names the columns the rows give.
      if (structured) Object.assign(bound, variant(bound.text, bound.marks, structured, rows.fields, present));
      return value;
    };
  } else if (cast !== undefined) {
    const inner = write;
    write = (v, _, bound) => {
      q.checks!.checkCast(name, cast, type, v, "sqlite");
      return inner(v, name, bound);
    };
  }
  if (codec !== undefined) {
    const inner = write;
    write = (v, _, bound) => inner(q.codecRuntime!.encodePlan(codec, v, name, "sqlite", q.libraries), name, bound);
  }
  return [name, !strict || (type.kind === "unknown" && members === undefined) ? 1 : type.kind === "json" ? 2 : 0, write];
}

const COUNT = { none: 0, one: 1, maybeOne: 2, many: undefined } as const;

/** The statement `q` defines, run on `drivers`. */
export function resolveSqlite(q: Module, drivers: Statement<"sqlite">["drivers"]): Statement<"sqlite"> {
  const { columns } = q;
  const order = q.order ?? q.params;
  // A name used again is bound at each of its places, with the value of its first.
  const first = new Map<string, number>();
  return {
    dialect: "sqlite",
    sql: q.text ?? q.sql,
    source: q.source,
    ...(q.sqlcommenter ? {} : { bare: 1 as const }),
    params: order.map((name, i) => {
      const at = first.get(name);
      if (at !== undefined) return at;
      first.set(name, i);
      return paramOf(q, name);
    }),
    row: columns && (q.value ? (v) => v[0] : (q.row ?? rowOf(columns.map(([name]) => name)))),
    read: columns?.map((_, i) => readerOf(q, i)),
    untyped: columns ? undefined : classReader("unknown"),
    count: COUNT[q.cardinality ?? "many"],
    ...(q.readOnly ? { readOnly: 1 as const } : {}),
    ...(!columns?.length || columns.some(([, kind]) => kind === "unknown" || kind === "int|float" || kind.split("|").includes("int8")) ? { bigints: 1 as const } : {}),
    drivers,
    key: q.key,
    ...(q.ordered ? { ordered: 1 as const } : {}),
    outer: q.outer,
    marks: q.marks,
    codecRuntime: q.codecs && q.codecRuntime,
  };
}
