// The type a clause writes after a value on SQL Server, `${term}::nvarchar(200)`, as a parameter cast
// to it in a `.sql` file: the names are the engine's (engine/core/src/structured.rs, `sqlserver_cast`),
// and so are its refusals. Read as the statement runs, since no build step reads a clause.
import { checkBoolean, checkBytes, checkDate, checkDecimal, checkFloat, checkInteger, checkPlain, checkText, checkUuid, type Check } from "./checks.ts";
import type { Declared } from "./drivers-sqlserver.ts";
import type { EngineType } from "./engine-type.ts";
import { castWriter } from "./pieces.ts";
import { writeNumber, writeWhole } from "./sqlserver-values.ts";
import type { Write } from "./statement.ts";
import { ParameterError } from "./values.ts";
import { writeBytes, writeWallClock } from "./writers.ts";

/** A parameter declared as the type, and what checks and writes its value. */
export type Cast = { readonly declared: Declared; readonly write: Write };

const BITS: Readonly<Record<string, number>> = { tinyint: 8, smallint: 16, int2: 16, int: 32, int4: 32, integer: 32, bigint: 64, int8: 64 };
const INTEGER = ["", "tinyint", "smallint", "", "int", "", "", "", "bigint"];

const casts = /* @__PURE__ */ new Map<string, Cast>();
/** The cast to the type `text` names. */
export function sqlserverCast(text: string): Cast {
  let cast = casts.get(text);
  if (!cast) casts.set(text, (cast = made(text)));
  return cast;
}

function made(text: string): Cast {
  const written = text.toLowerCase().replace(/\s+/g, " ").replace(/ ?([(),]) ?/g, "$1");
  const [, name = "", inside] = /^([^(]*)(?:\((.*)\))?$/.exec(written) ?? [];
  const refuse = (why: string): never => {
    throw new ParameterError(why);
  };
  const unknown = (): never => refuse(`SQL Server has no type \`${written}\` to write a clause's value as: write one of its types, as in \`::int\`, \`::decimal(10, 2)\`, \`::nvarchar(100)\`, \`::datetime2\` or \`::uniqueidentifier\`.`);
  const sizes = inside === undefined ? [] : inside.split(",").map((n) => (n === "max" ? Infinity : /^\d+$/.test(n) ? Number(n) : unknown()));
  const [size, scale = 0] = sizes;
  const of = (type: EngineType, check: Check, write: Write, ...declared: Declared): Cast => ({ declared, write: castWriter("sqlserver", check, written, type, write) });
  // One with no length or precision of its own.
  const plain = (): void => void (inside !== undefined && refuse(`SQL Server's \`${name}\` takes no length or precision: write \`::${name}\`, not \`::${written}\`.`));
  // A length from 1 to `most`, or `max`, which is what none means.
  const length = (most: number, need?: string): number | undefined => {
    if (size === undefined && need) refuse(`SQL Server's \`${name}\` with no length is one ${need}: write its length, as in \`::${name}(8)\`.`);
    if (sizes.length > 1 || size === 0 || (size !== undefined && size > most && (size !== Infinity || need))) unknown();
    return size === Infinity ? undefined : size;
  };
  const tick = (): { digits: number; tick: string } => {
    if (sizes.length > 1 || (size ?? 7) > 7) unknown();
    const digits = size ?? 7;
    return { digits, tick: digits ? `1/1${"0".repeat(digits)}` : "1" };
  };
  const text16 = (type: string, n: number | undefined) => of({ kind: "string", ...(n && { size: { unit: "code_unit", max: n } }) } as EngineType, checkText, (v) => v, type, n);
  // The database's code page isn't known here, so the driver measures what may not fit in it (`held`).
  const text8 = (type: string, n: number | undefined) => of({ kind: "string" }, checkText, (v) => v, type, n, undefined, n === undefined ? undefined : 1, 2);
  if (name in BITS) {
    plain();
    const bits = BITS[name]!;
    return of({ kind: "integer", bits, ...(bits === 8 && { unsigned: true as const }) }, checkInteger, bits === 64 ? writeNumber : writeWhole, INTEGER[bits / 8]!);
  }
  switch (name) {
    case "numeric":
    case "decimal":
    case "dec":
      if (size === undefined) refuse(`SQL Server's \`${name}\` with no precision and scale is \`decimal(18, 0)\`, which drops a value's fraction: write its precision and scale, as in \`::${name}(10, 2)\`.`);
      if (sizes.length > 2 || size! < 1 || size! > 38 || scale > size!) unknown();
      return of({ kind: "decimal", precision: size!, max_scale: scale }, checkDecimal, writeNumber, "decimal", size, scale);
    case "money":
    case "smallmoney":
      plain();
      return of({ kind: "decimal", precision: name === "money" ? 19 : 10, max_scale: 4 }, checkDecimal, writeNumber, name);
    case "real":
    case "float4":
    case "float8":
    case "double":
    case "double precision":
      plain();
    // falls through
    case "float": {
      if (sizes.length > 1 || size === 0 || (size ?? 53) > 53) unknown();
      const single = name === "real" || name === "float4" || (size ?? 53) < 25;
      return of({ kind: "float", exponent_bits: single ? 8 : 11, mantissa_bits: single ? 23 : 52 }, checkFloat, writeNumber, single ? "real" : "float");
    }
    case "bit":
    case "bool":
    case "boolean":
      plain();
      return of({ kind: "boolean" }, checkBoolean, (v) => v, "bit");
    case "uuid":
    case "uniqueidentifier":
      plain();
      return of({ kind: "uuid" }, checkUuid, (v) => v, "uniqueidentifier");
    case "text":
    case "ntext":
      plain();
      return text16("nvarchar", undefined);
    case "nvarchar":
      return text16("nvarchar", length(4000));
    case "nchar":
      return text16("nchar", length(4000, "character"));
    case "varchar":
    case "character varying":
      return text8("varchar", length(8000));
    case "char":
    case "character":
      return text8("char", length(8000, "character"));
    case "date":
      plain();
      return of({ kind: "date" }, checkDate, writeWallClock, "date");
    case "datetime":
    case "smalldatetime":
      if (inside !== undefined) refuse(`SQL Server's \`${name}\` takes no precision: write \`::datetime2(${inside})\`, or \`::${name}\`.`);
      return of({ kind: "datetime", tick: name === "datetime" ? "1/300" : "60", label: name }, checkDate, writeWallClock, name);
    case "timestamp":
    case "datetime2": {
      const { digits, tick: step } = tick();
      return of({ kind: "datetime", tick: step }, checkDate, writeWallClock, "datetime2", digits);
    }
    case "time": {
      const { digits, tick: step } = tick();
      return of({ kind: "time", tick: step }, checkPlain, writeWallClock, "time", digits);
    }
    case "timestamptz":
    case "datetimeoffset": {
      const { digits, tick: step } = tick();
      return of({ kind: "zoned_datetime", tick: step, offset_only: true }, checkPlain, (v) => v, "datetimeoffset", digits);
    }
    case "binary":
      if (size !== undefined) return of({ kind: "bytes", size: { exact: length(8000, "byte")! } }, checkBytes, writeBytes, "binary", size);
    // falls through
    case "bytea":
    case "blob":
    case "varbinary": {
      const most = length(8000);
      return of({ kind: "bytes", ...(most && { size: { max: most } }) }, checkBytes, writeBytes, "varbinary", most);
    }
    // The driver binds one as text, which no cast around it reads as XML.
    case "xml":
      return refuse(`A clause takes XML as its text on SQL Server: write \`cast(\${value}::nvarchar as xml)\`, not \`::${written}\`.`);
    // Its writer would be in every bundle.
    case "json":
    case "jsonb":
      return refuse(`A clause takes JSON as its text on SQL Server: write \`\${JSON.stringify(value)}::nvarchar\`, not \`::${written}\`.`);
  }
  return unknown();
}
