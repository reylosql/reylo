// A Postgres query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/postgres-values.ts): what `defineQuery` runs.
import type { Inputs, QueryDefinition } from "./definition.ts";
import { bareName, holdsWholeArrays, type EngineType } from "./engine-type.ts";
import { readExactJson } from "./pieces.ts";
import { ARRAY_OIDS, builtin, SCALAR_OIDS } from "./postgres-live.ts";
import { kindReader, literalWriter, liveColumns, liveRows, moneyCheck, vectorWriter, wholeArrayWriter, writeHstore, writeMoney } from "./postgres-rare.ts";
import { arrayReader, arrayWriter, numericWriter, writeDate, writeFloat, writeInterval, writeJsonText, writeTimestamptz } from "./postgres-values.ts";
import { resolved, wrapped } from "./resolve.ts";
import { orderedWriter, rowOrder } from "./row-order.ts";
import type { Read, Statement, Write } from "./statement.ts";
import { allReaders, elementKind, geometric, holdsDecimal, isRareKind, isRowKind, wholeArrayKind, type Kind } from "./values.ts";
import { writeBytes } from "./writers.ts";

type Module = QueryDefinition<"postgres">;

/** The reader of a column of `kind`, from the text the server writes; none where the text is its value. */
function readerOf(q: Module, i: number): Read | undefined {
  const [, kind, delim] = q.columns![i]!, plan = q.nonFinite?.[i], exact = plan ? holdsDecimal(plan) : false;
  const element = elementKind(kind);
  if (isRareKind(element) || wholeArrayKind(element) !== undefined) return kindReader(kind, delim, exact, q.nestedArrays);
  const scalar = exact && element === "json" ? readExactJson : (allReaders[element] as Read | undefined);
  // An array of JSON is held to its dimensions whatever the project allows: its value can't tell a level from a JSON array.
  return element === kind ? scalar : arrayReader(scalar, delim, q.nestedArrays && element !== "json" ? Infinity : (kind.length - element.length) / 2);
}

/** The writer of a value of `type`, which is no array; none where every driver writes the value as Postgres reads it. */
function scalarWriter(type: EngineType, kind: Kind): Write | undefined {
  if (type.kind === "json") return writeJsonText;
  switch (kind) {
    case "vector":
      return vectorWriter(bareName(type));
    case "hstore":
      return writeHstore;
    case "money":
      return writeMoney;
    case "bytes":
      return writeBytes;
    case "timestamptz":
      return writeTimestamptz;
    case "date":
    case "timestamp":
      return writeDate;
    case "interval":
      return writeInterval;
    case "decimal":
      return type.kind === "decimal" && !(type.nan && type.infinity) ? numericWriter(type.nan === true) : undefined;
    case "float":
    case "unknown":
      return writeFloat;
  }
  return isRareKind(kind) ? literalWriter(type) : undefined;
}

/** A parameter's writer by its type and kind. */
function plainWriter({ type, kind = "text", delimiter }: Inputs[string]): Write | undefined {
  if (type.kind !== "array" || !kind.endsWith("[]")) return scalarWriter(type, kind);
  if (holdsWholeArrays(type)) return wholeArrayWriter(type.element.type, delimiter);
  let inner: EngineType = type;
  for (let k = kind; k.endsWith("[]"); k = k.slice(0, -2)) if (inner.kind === "array") inner = inner.element.type;
  if (inner.kind === "never") return literalWriter(type);
  return arrayWriter(scalarWriter(inner, elementKind(kind)), delimiter, elementKind(kind));
}

/** Whether a value of `t` holds a row value, whose text names no field. */
const holdsRow = (t: EngineType): boolean => (t.kind === "struct" ? geometric(t) === undefined && (t.label !== undefined || t.fields.some((f) => holdsRow(f.type))) : t.kind === "array" ? holdsRow(t.element.type) : (t.kind === "range" || t.kind === "multirange") && holdsRow(t.subtype));
/** The writer `make` gives of `type`, its row values in the live order where it holds one. */
const ordered = <W extends Write | undefined>(type: EngineType, make: (type: EngineType) => W): Write | W => (holdsRow(type) ? orderedWriter(type, (type) => make(type)!) : make(type));
const writerOf = (input: Inputs[string]): Write | undefined => ordered(input.type, (type) => plainWriter({ ...input, type }));

const holdsMoney = (t: EngineType): boolean => (t.kind === "opaque" ? bareName(t) === "money" : t.kind === "array" ? holdsMoney(t.element.type) : t.kind === "struct" && t.fields.some((f) => holdsMoney(f.type)));

/** A built-in type of each kind whose values are converted. */
const OIDS = /* @__PURE__ */ (() => new Map([...Object.keys(SCALAR_OIDS).map(Number), ...ARRAY_OIDS.keys()].flatMap((oid) => (/^(?:text|decimal)/.test(builtin(oid)!.kind) ? [] : [[builtin(oid)!.kind, oid] as const]))))();

/** The statement `q` defines. */
export function resolvePostgres(q: Module): Statement<"postgres"> {
  const { columns, inputs = {} } = q;
  const money = Object.keys(inputs).find((name) => holdsMoney(inputs[name]!.type));
  const check = money === undefined ? undefined : moneyCheck(money);
  const rows = new Set(Object.keys(inputs).filter((name) => holdsRow(inputs[name]!.type)));
  const statement = resolved(q, { writerOf, ordered, json: writeJsonText, untyped: (v, _, bound) => ((bound.given ??= []).push(bound.values.length), v) });
  return {
    ...statement,
    // A row value, which may be written again once the client is asked, is written at each of its places.
    params: statement.params.map((p) => (typeof p === "number" && rows.has((statement.params[p] as readonly [string])[0]) ? statement.params[p]! : p)),
    // Without a client to ask (a Standard Query), a row value's fields are in the order they were built in.
    read: columns?.map((_, i) => wrapped(q, i, readerOf(q, i), readExactJson)),
    live: !columns ? liveColumns : columns.some(([, kind]) => isRowKind(elementKind(kind))) ? liveRows(columns, q.nestedArrays, columns.map((_, i) => (read) => wrapped(q, i, read, readExactJson)!)) : undefined,
    before: rows.size ? rowOrder(check) : check,
    // A kind names no one type: any its values are read alike as stands for it.
    oids: columns?.map(([, kind]) => OIDS.get(kind)),
  };
}
