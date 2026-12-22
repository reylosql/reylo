// A SQL Server query defined by its columns' kinds and its parameters' types, resolved to the
// readers, writers and declarations a build step's module names outright: what `defineQuery` runs.
import type { Declared } from "./drivers-sqlserver.ts";
import type { Inputs, QueryModule } from "./execute.ts";
import { bareName } from "./engine-type.ts";
import { resolved } from "./resolve.ts";
import { readBigInteger, readDecimal, readDocument, writeDocument, writeNumber, writeWhole } from "./sqlserver-values.ts";
import type { Read, Statement, Write } from "./statement.ts";
import { exactJson, holdsDecimal, numbersInJson, type Kind } from "./values.ts";
import { writeBytes, writeInstant, writeWallClock } from "./writers.ts";

type Module = QueryModule<"sqlserver">;

const READERS: Readonly<Record<Kind, Read>> = { int8: readBigInteger, decimal: readDecimal, json: readDocument };

function readerOf(q: Module, i: number): Read | undefined {
  const [name, kind] = q.columns![i]!;
  let read = READERS[kind];
  const plan = q.nonFinite?.[i];
  if (plan) {
    const parse: Read = kind === "json" && holdsDecimal(plan) ? (v) => (typeof v === "string" ? exactJson(v) : v) : (read ?? ((v) => v));
    read = (v, column) => numbersInJson(parse(v, column), plan, column, (codec, text) => q.codecRuntime!.decodePlan(codec as never, text, column, q.libraries));
  }
  const codec = q.codecs?.[name];
  if (codec === undefined) return read;
  const inner = read;
  return (v, column) => q.codecRuntime!.decodePlan(codec, inner ? inner(v, column) : v, column, q.libraries);
}

function writerOf({ type, kind }: Inputs[string]): Write | undefined {
  if (type.kind === "json") return writeDocument;
  if (/^(?:tiny|small)?int$/.test(bareName(type))) return writeWhole;
  switch (kind) {
    case "bytes":
      return writeBytes;
    case "date":
    case "timestamp":
      return writeWallClock;
    case "timestamptz":
      return writeInstant;
    case "int8":
    case "float":
    case "decimal":
      return writeNumber;
  }
  return undefined;
}

/** A parameter's declaration, from the type the analysis deduced for it. */
function declared({ type: t, bindLength }: Inputs[string]): Declared | undefined {
  const name = bareName(t);
  // A time's scale, from its tick: `1/1000` is 3 digits past the second.
  const tick = (t as { tick?: string }).tick;
  const scale = tick === "1" ? 0 : (tick?.match(/^1\/1(0+)$/)?.[1]?.length ?? 7);
  const size = t.kind === "string" || t.kind === "bytes" ? t.size : undefined;
  switch (name) {
    case "decimal":
    case "numeric": {
      const { precision = 18, max_scale = 0 } = t as { precision?: number; max_scale?: number };
      return [name, precision, max_scale];
    }
    case "time":
    case "datetime2":
    case "datetimeoffset":
      return [name, scale];
    // A name is an nvarchar, and a JSON parameter its text, which the statement reads as an nvarchar(max).
    case "sysname":
    case "nchar":
    case "nvarchar":
    case "char":
    case "varchar":
    case "binary":
    case "varbinary": {
      const encoding = t.kind === "string" ? t.encoding : undefined;
      const bytes = t.kind !== "string" || !name.includes("char") || name.startsWith("n") ? undefined : encoding === undefined ? 2 : /^(?:windows-|IBM)/.test(encoding) ? 1 : undefined;
      return [name === "sysname" ? "nvarchar" : name, bindLength ?? size?.exact ?? size?.max, undefined, bindLength === undefined ? undefined : 1, bytes];
    }
    case "json":
    case "jsonb":
      return ["nvarchar"];
  }
  return /^(?:bit|(?:tiny|small|big)?int|(?:small)?money|float|real|n?text|image|uniqueidentifier|date|(?:small)?datetime|xml)$/.test(name) ? [name] : undefined;
}

/** The statement `q` defines, run on `drivers`. */
export function resolveSqlserver(q: Module, drivers: Statement<"sqlserver">["drivers"]): Statement<"sqlserver"> {
  const { order = q.params } = q;
  return {
    ...resolved(q, drivers, { writerOf, json: writeDocument }),
    read: q.columns?.map((_, i) => readerOf(q, i)),
    declare: order.map((name) => q.inputs?.[name] && declared(q.inputs[name]!)),
  };
}
