// A SQL Server query defined by its columns' kinds and its parameters' types, resolved to the
// readers, writers and declarations a build step's module names outright: what `defineQuery` runs.
import type { Declared } from "./drivers-sqlserver.ts";
import type { Inputs, QueryDefinition } from "./definition.ts";
import { bareName } from "./engine-type.ts";
import { readExactJson, type WrittenRead } from "./pieces.ts";
import { resolved, wrapped } from "./resolve.ts";
import { readBigInteger, readDecimal, readDocument, readWrittenBytes, readWrittenTime, writeDocument, writeNumber, writeWhole } from "./sqlserver-values.ts";
import type { Read, Statement, Write } from "./statement.ts";
import type { Kind } from "./values.ts";
import { writeBytes, writeInstant, writeWallClock } from "./writers.ts";

type Module = QueryDefinition<"sqlserver">;

const READERS: Readonly<Record<Kind, Read>> = { int8: readBigInteger, decimal: readDecimal, json: readDocument };

/** What each kind's value inside a document is read by. */
const INSIDE: Readonly<Record<Kind, WrittenRead>> = { bytes: readWrittenBytes, timestamp: readWrittenTime, timestamptz: readWrittenTime, time: readWrittenTime };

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

/** The code page of a text type: its name where it writes a character in one byte (`Declared`). */
const page = (t: Inputs[string]["type"]): Declared[4] => (t.kind !== "string" ? undefined : t.encoding === undefined ? 2 : /^(?:windows-|IBM)/.test(t.encoding) ? t.encoding : undefined);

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
      return bindLength === undefined ? [name, scale] : [name, scale, undefined, 2];
    case "datetime":
    case "smalldatetime":
      return bindLength === undefined ? [name] : [name, undefined, undefined, 2];
    // A name is an nvarchar, and a JSON parameter its text, which the statement reads as an nvarchar(max).
    case "sysname":
    case "nchar":
    case "nvarchar":
    case "char":
    case "varchar":
    case "binary":
    case "varbinary": {
      return [name === "sysname" ? "nvarchar" : name, bindLength ?? size?.exact ?? size?.max, undefined, bindLength === undefined ? undefined : 1, name.includes("char") && !name.startsWith("n") ? page(t) : undefined];
    }
    case "text":
      return [name, undefined, undefined, undefined, page(t)];
    case "json":
    case "jsonb":
      return ["nvarchar"];
  }
  return /^(?:bit|(?:tiny|small|big)?int|(?:small)?money|float|real|ntext|image|uniqueidentifier|date|xml)$/.test(name) ? [name] : undefined;
}

/** The statement `q` defines. */
export function resolveSqlserver(q: Module): Statement<"sqlserver"> {
  const { order = q.params } = q;
  return {
    ...resolved(q, { writerOf, json: writeDocument }),
    read: q.columns?.map(([, kind], i) => wrapped(q, i, READERS[kind], readExactJson, (kind) => INSIDE[kind])),
    declare: order.map((name) => q.inputs?.[name] && declared(q.inputs[name]!)),
  };
}
