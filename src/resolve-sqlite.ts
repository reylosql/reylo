// A SQLite query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/sqlite-values.ts): what `defineQuery`
// runs, and a module or a file an earlier reylo wrote.
import type { Inputs, QueryModule } from "./execute.ts";
import { membersOf, type EngineType } from "./engine-type.ts";
import { resolved } from "./resolve.ts";
import { classReader, readBigInteger, readDocument, readInteger, readText, readTruth, writeBigInteger, writeDocument, writeInteger, writeValue } from "./sqlite-values.ts";
import type { Read, Statement, Write } from "./statement.ts";
import { exactJson, holdsDecimal, numbersInJson, type Kind } from "./values.ts";
import { writeBytes, writeWallClock } from "./writers.ts";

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
  if (kind === "bytes") return writeBytes;
  if (kind === "date" || kind === "timestamp") return writeWallClock;
  return kind === "int8" ? writeBigInteger : integersOnly(input.type) ? writeInteger : writeValue;
}

/** The statement `q` defines, run on `drivers`. */
export function resolveSqlite(q: Module, drivers: Statement<"sqlite">["drivers"]): Statement<"sqlite"> {
  const { columns } = q;
  return {
    // A query defined by hand without its parameters' types binds each value as it is given.
    ...resolved(q, drivers, { writerOf, json: writeDocument, untyped: (v, n, b) => (typeof v === "boolean" ? v : writeValue(v, n, b)) }),
    read: columns?.map((_, i) => readerOf(q, i)),
    untyped: columns ? undefined : classReader("unknown"),
    ...(!columns?.length || columns.some(([, kind]) => kind === "unknown" || kind === "int|float" || kind.split("|").includes("int8")) ? { bigints: 1 as const } : {}),
  };
}
