// SQL Server's driver, `mssql` over tedious, on a statement the build resolved (src/statement.ts).
//
// Each parameter is bound with the type the analysis deduced for it (`declare`), so that a
// `varchar` column is compared with a `varchar` and a decimal parameter keeps its scale:
//
// - a text or binary value longer than the deduced length is declared at its own, so that the
//   server meets it as SQL Server would (a comparison matches nothing, a write fails with error
//   2628) rather than the protocol, unless that could change a result's type;
// - text with a character the database's code page lacks is refused for a `varchar`, since tedious would
//   write a `?` in its place;
// - a decimal the deduced type would round or refuse goes as that type widened to hold it, so that it is
//   compared as the number it is, and only a column it is written to rounds it;
// - a decimal is written exactly or refused: a tedious before `options.decimalAsString` writes one
//   through a JavaScript number;
// - a date or a time goes as a Date of its fields in UTC, the digits past the millisecond in
//   `nanosecondDelta`, and a `datetimeoffset` as one of its instant whose `offsetMinutes`, and
//   `getTimezoneOffset()` for a tedious from before it reads that, give the offset it was written with.
//
// Its dates and times come back as Dates read in UTC (the pool's `options.useUTC`, on by default)
// and become their text, to the column's scale.
import type { AnyClient } from "./definition.ts";
import { cutFraction } from "./engine-type.ts";
import { readBigInteger, readDecimal } from "./sqlserver-values.ts";
import { sqlserverCast } from "./sqlserver-casts.ts";
import { refuseAt, rowBy, rowsOf, sent, type Bound, type Driver, type Read, type Statement } from "./statement.ts";
import { DecodeError, describe, utf8Length } from "./values.ts";

type Q = Statement<"sqlserver">;

/**
 * A placeholder's SQL type, its length or precision (none for a decimal of no fixed digits), and its scale. Of a text or a binary one,
 * `held` says a longer declaration could change the result's type, so a value past the length is
 * refused, or 2 of a time, a finer value cut; and `page` its code page, by name where it writes a character in one byte, or 2 where
 * a character may take two, as many bytes as in UTF-8 at most. Without it, one
 * writes UTF-8 or UTF-16.
 */
export type Declared = readonly [type: string, size?: number | undefined, scale?: number | undefined, held?: 1 | 2 | undefined, page?: string | 2 | undefined];

/** The `TYPES` of `mssql`: each SQL type's factory, `Decimal(precision, scale)`, by its name in any case. */
type Types = Readonly<Record<string, ((...args: number[]) => unknown) | undefined>> & { readonly MAX?: number };
type Column = { name: string; type?: { declaration?: string }; scale?: number };

/** A request's answer, its rows buffered and read by place whatever the pool's defaults. */
async function ask(request: AnyClient, text: string): Promise<any> {
  const { stream, arrayRowMode } = request;
  Object.assign(request, { stream: false, arrayRowMode: true });
  try {
    return await request.query(text);
  } finally {
    Object.assign(request, { stream, arrayRowMode });
  }
}

const ASCII = /^[\x00-\x7f]*$/;
/** The types whose text is written in the database's code page. */
const PAGED = /^(?:(?:var)?char|text)$/;

/** Whether each character of `text` is the one its own low byte is on the code page, as ASCII's are on every one. A page the decoder can't name, or that takes more bytes, is held to keep no other: on Shift JIS that also refuses the control character U+0080, which it would. */
function lowBytesKeep(text: string, page: string | 2 | undefined): boolean {
  if (ASCII.test(text)) return true;
  try {
    const decoder = new (globalThis as any).TextDecoder(page);
    return [...text].every((c) => decoder.decode(Uint8Array.of(c.charCodeAt(0))) === c);
  } catch {
    return false;
  }
}

/** `mssql`'s driver on the `TYPES` of the app's own `mssql`, and whether that one writes a varchar as each character's low byte (`lowBytes`). */
export const mssql = (types: Types, lowBytes: boolean): Driver<"sqlserver"> => ({
  dialect: "sqlserver",
  label: "an mssql ConnectionPool or Transaction",
  is: (c) => typeof c.request === "function" && (typeof c.connect === "function" || typeof c.begin === "function"),
  run: (c, q, bound) => onMssql(types, lowBytes, c, c.request(), q, bound),
});

async function onMssql(types: Types, lowBytes: boolean, c: AnyClient, request: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  let at: AnyClient | undefined = request;
  while (at && !at.config?.options) at = at.parent;
  if (at?.config.options.useUTC === false) throw new TypeError("Reylo reads SQL Server's dates and times in UTC, and this pool reads them in the process's time zone: create it with options.useUTC left on, its default.");
  const { signal } = bound, values = [...bound.values];
  // A clause's value is written here, as the type beside it says.
  const declare = (q.declare ?? []).map((type, i): Declared | undefined => {
    if (typeof type !== "string") return type;
    const at = q.params[i] as readonly [string], { declared, write } = sqlserverCast(type);
    if (values[i] !== null) values[i] = write(values[i], at[0], bound);
    return declared;
  });
  const going = <T>(v: T): T => {
    if (signal?.aborted) throw signal.reason;
    return v;
  };
  for (const [i, type] of declare.entries()) {
    if (!type || !PAGED.test(type[0])) continue;
    // `mssql` binds an object as what its valueOf() gives, and a stream piece by piece.
    const text = (values[i] = (values[i] as object | null | undefined)?.valueOf() ?? null);
    if (text !== null && typeof text === "object" && Symbol.asyncIterator in text) refuseAt(q, i, `text for a SQL Server ${type[0]}, which takes a string, not a stream.`);
    if (typeof text !== "string" || ASCII.test(text)) continue;
    const held = going(await charactersOf(c));
    for (const ch of text) {
      // A database in UTF-8 holds every character, which half of a surrogate pair is not.
      if (ch < "\x80" || (held ? held.has(ch) : !/^[\ud800-\udfff]$/.test(ch))) continue;
      refuseAt(q, i, `text for a SQL Server ${type[0]} with the character ${ch} (U+${ch.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}), which the database's code page doesn't have, so mssql would send a ? in its place: keep such text in an nvarchar column, or for a _UTF8 column cast the parameter: cast(… as nvarchar(max)).`);
    }
  }
  // On a code page of two bytes (CP932), a text may fit though its UTF-8 would not: the server measures those together.
  const measured: number[] = [];
  const unsure = values.flatMap((v, i) => {
    const [, size = 0, , held, page] = declare[i] ?? [""];
    return held && page === 2 && typeof v === "string" && v.length <= size && utf8Length(v) > size ? [i] : [];
  });
  if (unsure.length && typeof request.parent?.request === "function") {
    const probe = request.parent.request();
    for (const i of unsure) probe.input(`p_${i + 1}`, typed(types, ["varchar"], ""), values[i]);
    const row = going(await ask(probe, `select ${unsure.map((i) => `convert(int, datalength(@p_${i + 1}))`)}`)).recordset?.[0];
    unsure.forEach((i, j) => row?.[j] >= 0 && (measured[i] = row[j]));
  }
  // Every declaration is made before anything reaches a caller's own request.
  const inputs = [];
  for (const [i, value] of values.entries()) {
    const v = DECIMAL.test(declare[i]?.[0] ?? "") && value != null ? plain(String(value)) : value;
    const wide = widened(declare[i], v);
    const [d, bound] = wide && (floatKeeps(v as string, wide) || going(await writesDecimals(c))) ? [wide, v] : timed(declare[i], v);
    if (d && DECIMAL.test(d[0]) && typeof v === "string" && !floatKeeps(v, d) && !going(await writesDecimals(c))) refuseAt(q, i, `a SQL Server ${d[0]}, which tedious would write as ${parseFloat(v)}: Reylo binds its exact text, which tedious writes with the pool's options.decimalAsString set to true.`);
    if (lowBytes && d && PAGED.test(d[0]) && typeof v === "string" && !lowBytesKeep(v, d[4])) refuseAt(q, i, `text for a SQL Server ${d[0]} with a character that mssql before version 8 writes as another: upgrade it, to 11 or later.`);
    inputs.push(d ? [typed(types, d, v, (why) => refuseAt(q, i, why), measured[i]), bindable(d[0], bound, (why) => refuseAt(q, i, why))] : [bindable("", v)]);
  }
  inputs.forEach((input, i) => request.input(`p_${i + 1}`, ...input));
  const result = await ask(request, sent(q, bound.text));
  // The columns are the batch's first result set's: one a procedure sends after it has no type here.
  if (result?.recordsets?.length > 1) throw new TypeError(`${q.source ?? "The statement"} returned ${result.recordsets.length} result sets, and Reylo types a batch's first alone: return the others from files of their own.`);
  const columns: Column[] = result?.columns?.[0] ?? [];
  const names = columns.map((m) => m.name);
  return rowsOf(q, result?.recordset ?? [], names, false, undefined, q.row ? undefined : { row: rowBy(q, names) }, columns.map(given));
}

/** `mssql`'s name of each type, by SQL Server's. */
const NAMES: Readonly<Record<string, string>> = { bit: "Bit", tinyint: "TinyInt", smallint: "SmallInt", int: "Int", bigint: "BigInt", decimal: "Decimal", numeric: "Numeric", money: "Money", smallmoney: "SmallMoney", float: "Float", real: "Real", char: "Char", nchar: "NChar", binary: "Binary", varchar: "VarChar", nvarchar: "NVarChar", varbinary: "VarBinary", text: "Text", ntext: "NText", image: "Image", uniqueidentifier: "UniqueIdentifier", date: "Date", time: "Time", datetime2: "DateTime2", datetime: "DateTime", smalldatetime: "SmallDateTime", datetimeoffset: "DateTimeOffset", xml: "Xml" };
const SIZED = /^n?(?:var)?(?:char|binary)$/;
const DECIMAL = /^(?:decimal|numeric|(?:small)?money)$/;

/** A placeholder's type as `mssql`'s factory makes it, for the value `v` it binds. */
function typed(types: Types, [type, size, scale, held, page]: Declared, v: unknown, refuse?: (why: string) => never, measured?: number): unknown {
  const make = (name: string, ...args: number[]) => types[NAMES[name]!]?.(...args);
  if (!SIZED.test(type)) return size === undefined ? make(type) : make(type, size, ...(scale === undefined ? [] : [scale]));
  const unicode = type.startsWith("n"), binary = type.endsWith("binary");
  // tedious sends a stream as MAX even with an explicit length.
  if (held && v !== null && (binary ? !(v instanceof Uint8Array) || Symbol.asyncIterator in v : typeof v !== "string")) refuse!(`a ${type} of a known length, which takes a ${binary ? "Uint8Array" : "string"}, not ${describe(v)}.`);
  const length = measured ?? (typeof v === "string" ? (unicode || typeof page === "string" ? v.length : utf8Length(v)) : v instanceof Uint8Array ? v.byteLength : 0);
  const wide = `${unicode ? "n" : ""}var${binary ? "binary" : "char"}`;
  if (held && length > size!) refuse!(`longer than ${type}(${size}), and a longer declaration could change the result type: cast the parameter to ${wide}(max) in the query.`);
  if (length <= (size ?? 1) && !type.includes("var")) return make(type, size ?? 1);
  // 65535 is the length `mssql` reads as MAX.
  return make(wide, size === undefined || length > (unicode ? 4000 : 8000) ? (types.MAX ?? 65535) : Math.max(size, length));
}

const pad = (n: number, width = 2) => String(n).padStart(width, "0");
const DAY = "([+-]?\\d{4,6})-(\\d\\d)-(\\d\\d)", CLOCK = "(\\d\\d):(\\d\\d):(\\d\\d)(?:\\.(\\d+))?";
/** The text of each type of date and time. */
const timeText = (type: string) => (type === "date" ? `${DAY}()()()()` : type === "time" ? `()()()${CLOCK}` : /^(?:small)?datetime2?$/.test(type) ? `${DAY}[T ]${CLOCK}` : type === "datetimeoffset" ? `${DAY}[T ]${CLOCK}\\s*(?:Z|([+-])(\\d\\d):?(\\d\\d))` : undefined);

/** A value as tedious binds its type: a date's or a time's text as a Date, cut to the 7 digits the server keeps at most, and bytes as a plain Buffer over them, which `mssql`'s valueOf() makes no stream of. */
function bindable(type: string, v: any, refuse?: (why: string) => never): unknown {
  const { Buffer } = globalThis as { Buffer?: { from(buffer: ArrayBufferLike, offset: number, length: number): Uint8Array } };
  if (v instanceof Uint8Array && Buffer) return Buffer.from(v.buffer, v.byteOffset, v.byteLength);
  const pattern = typeof v === "string" ? timeText(type) : undefined;
  if (!pattern) return v;
  const bad = () => refuse!(`a SQL Server ${type}, and ${JSON.stringify(v)} is not its text.`);
  const [, y, mo, d, h, m, s, fraction = "", sign, oh, om] = new RegExp(`^${pattern}$`, "i").exec(v) ?? bad();
  const digits = fraction.padEnd(7, "0"), fields = [+(y || 1970), +(mo || 1), +(d || 1), +h!, +m!, +s!] as const;
  const at = new Date(0);
  at.setUTCFullYear(fields[0], fields[1] - 1, fields[2]);
  at.setUTCHours(fields[3], fields[4], fields[5], +digits.slice(0, 3));
  // A day or a time the calendar lacks (2026-02-30, 24:00:00) rolls onto another in a Date.
  if ([at.getUTCFullYear(), at.getUTCMonth() + 1, at.getUTCDate(), at.getUTCHours(), at.getUTCMinutes(), at.getUTCSeconds()].some((n, i) => n !== fields[i])) bad();
  const offset = sign ? +`${sign}1` * (+oh! * 60 + +om!) : 0;
  // An offset past SQL Server's ±14:00, or of 60 minutes or more, is none it reads.
  if (sign && (+om! >= 60 || Math.abs(offset) > 840)) bad();
  at.setTime(at.getTime() - offset * 60000);
  Object.defineProperty(at, "nanosecondDelta", { value: +digits.slice(3, 7) / 1e7 });
  if (type === "datetimeoffset") Object.defineProperties(at, { offsetMinutes: { value: offset }, getTimezoneOffset: { value: () => -offset } });
  return at;
}

/** What reads a column's value by the SQL type its metadata names, where that alone says what it is. */
function given({ type, scale = 7 }: Column): Read | undefined {
  const sql = type?.declaration?.toLowerCase() ?? "";
  if (sql === "bigint") return readBigInteger;
  if (DECIMAL.test(sql)) return readDecimal;
  if (sql === "uniqueidentifier") return (v) => (typeof v === "string" ? v.toUpperCase() : v);
  return /^(?:date|time|(?:small)?datetime)/.test(sql) ? (v, name) => clockText(v, name, sql, scale) : undefined;
}

/** A date's or a time's text, of the type `sql`, from the Date tedious reads it as. */
function clockText(v: unknown, name: string, sql: string, scale: number): string {
  const { nanosecondsDelta = 0, offsetMinutes } = v as { nanosecondsDelta?: number; offsetMinutes?: number };
  if (!(v instanceof Date)) throw new DecodeError(`Column "${name}" is a SQL Server ${sql}, which tedious gave as ${describe(v)}.`);
  const zoned = sql === "datetimeoffset";
  if (zoned && offsetMinutes === undefined) throw new DecodeError(`Column "${name}" is a SQL Server datetimeoffset, and the pool's tedious gave its instant without the offset it was written with: Reylo returns both, which tedious gives on a Date's offsetMinutes from the version that adds it.`);
  const offset = zoned ? offsetMinutes! : 0, d = new Date(v.getTime() + offset * 60000);
  const digits = pad(d.getUTCMilliseconds() * 10000 + Math.round(nanosecondsDelta * 1e7), 7).slice(0, sql === "datetime" ? 3 : sql === "smalldatetime" ? 0 : scale);
  const day = `${pad(d.getUTCFullYear(), 4)}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
  const clock = `${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}:${pad(d.getUTCSeconds())}${digits && `.${digits}`}`;
  const minutes = Math.abs(offset);
  return sql === "date" ? day : sql === "time" ? clock : `${day}T${clock}${zoned ? `${offset < 0 ? "-" : "+"}${pad(Math.floor(minutes / 60))}:${pad(minutes % 60)}` : ""}`;
}

/** A decimal's text with no exponent, `0.0000001` for `1e-7`, unless it is past any decimal of SQL Server's. */
function plain(text: string): string {
  const [, sign, whole = "", part = "", exponent] = /^\s*([+-]?)(\d*)\.?(\d*)e([+-]?\d+)\s*$/i.exec(text) ?? [];
  const digits = whole + part, point = whole.length + +exponent!, at = Math.max(point, 0);
  if (!digits || !(Math.abs(point) < 99)) return text;
  const after = "0".repeat(at - point) + digits.slice(at);
  return sign + (digits.slice(0, at).padEnd(at, "0") || "0") + (after && `.${after}`);
}

/**
 * The type `d` of a decimal widened to hold `v`, where it would round or refuse it. One of no digits
 * makes a product, which SQL Server keeps few decimals of where its factors have more than 38 digits
 * between them, so it goes with those it needs, or with 16, for a quotient that is a factor.
 */
function widened(d: Declared | undefined, v: unknown): Declared | undefined {
  if (!d || !DECIMAL.test(d[0]) || typeof v !== "string") return undefined;
  const money = d[0].endsWith("money"), [type, size, scale = money ? 4 : 0] = d;
  const [, before = "", after = ""] = /^\s*[+-]?(\d*)(?:\.(\d*))?\s*$/.exec(v) ?? [];
  const whole = before.replace(/^0+/, "").length;
  let part = after.length;
  while (after[part - 1] === "0") part--;
  if (whole + part > 38) return undefined;
  // With a digit to spare, which round() may carry into.
  if (!money && size === undefined) return ["decimal", Math.min(Math.max(whole + 1 + part, 16), 38), Math.max(part, 15 - whole)];
  // A money holds only part of the numbers with as many digits as its largest.
  const holds = type === "money" ? 14 : type === "smallmoney" ? 5 : size! - scale;
  if (part <= scale && whole <= holds) return undefined;
  const places = Math.max(part, Math.min(scale, 37 - whole));
  return ["decimal", Math.min(Math.max(whole, holds) + 1 + places, 38), places];
}

/**
 * A time's type and its text as it is bound. A finer one than its type holds, which tedious would
 * round or cut, goes as a type that holds it: a column it is compared with is then compared with the
 * value itself, by the same index, and one it is written to rounds it by the server's own rule. Where
 * the wider type would be a result's, or arithmetic would refuse it (`held`), it is cut to its type.
 * A `datetime` holds each 300th of a second and is read as its nearest millisecond, which ends in 0, 3
 * or 7 and names it again only as a `datetime`.
 */
function timed(d: Declared | undefined, v: unknown): readonly [Declared | undefined, unknown] {
  const [type, scale, , held] = d ?? [""];
  if (!type.includes("time") || typeof v !== "string") return [d, v];
  const part = /:\d\d\.(\d*[1-9])/.exec(v)?.[1] ?? "", legacy = type === "datetime";
  if (type === "smalldatetime" ? !part && !/:\d\d:(?!00)/.test(v) : legacy ? /^(\d\d?|\d\d[37])?$/.test(part) : part.length <= scale!) return [d, v];
  if (!held) return [[type.replace(/^(small)?datetime$/, "datetime2"), 7], v];
  // tedious cuts a smalldatetime to its minute itself.
  return [d, v.replace(/\.(\d+)/, (_, fraction: string) => `.${cutFraction(fraction, scale!, legacy)}`)];
}

/**
 * Whether a tedious that reads a decimal parameter with parseFloat writes `text` exactly: it
 * writes the integer `value * 10 ** scale` is, a money's as it is and a decimal's rounded half away
 * from zero, as SQL Server rounds it. Text that is no plain decimal, such as `1e5`, goes through
 * parseFloat on every tedious.
 */
function floatKeeps(text: string, [type, size, declared = 0]: Declared): boolean {
  const money = type.endsWith("money"), scale = money ? 4 : declared;
  const [plain, sign, whole = "", part = ""] = /^\s*([+-]?)(\d*)(?:\.(\d*))?\s*$/.exec(text) ?? [];
  if (plain === undefined || !(whole + part)) return true;
  if (!money && size === undefined) return false;
  const kept = BigInt(whole + part.slice(0, scale).padEnd(scale, "0")) + BigInt(part.charAt(scale) >= "5" ? 1 : 0);
  const scaled = parseFloat(text) * 10 ** scale;
  const written = money ? scaled : Math.sign(scaled) * Math.round(Math.abs(scaled));
  return Number.isInteger(written) && BigInt(written) === (sign === "-" ? -kept : kept);
}

/** What `of` answers for the pool `c` runs on, asked until it has answered once. Two that ask at once each do: a transaction can't wait for a request of the pool, which may be waiting for its connection. */
async function oncePerPool<T>(known: WeakMap<object, { answer: T }>, c: AnyClient, of: () => Promise<T>): Promise<T> {
  let pool = c;
  while (pool.parent) pool = pool.parent;
  let answered = known.get(pool);
  if (!answered) known.set(pool, (answered = { answer: await of() }));
  return answered.answer;
}

const exact = /* @__PURE__ */ new WeakMap<object, { answer: boolean }>();
/** Whether the tedious of the pool `c` runs on reads a decimal as its text, which the version that writes one exactly also adds. */
const writesDecimals = (c: AnyClient): Promise<boolean> =>
  oncePerPool(exact, c, async () => typeof (await ask(c.request(), "select cast(1.5 as decimal(2, 1)) as d"))?.recordset?.[0]?.[0] === "string").catch(() => false);

// Each character the database's own conversion gives back, but for the control and private ones tedious has no byte for: in UTF-16, which no handler an app gives `mssql` for its text reads.
const HELD = `with d as (select v from (values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9), (10), (11), (12), (13), (14), (15)) d (v)), n as (select a.v * 4096 + b.v * 256 + c.v * 16 + d.v as n from d a, d b, d c, d d)
select case when collationproperty(convert(nvarchar(128), databasepropertyex(db_name(), 'Collation')), 'CodePage') <> 65001 then (select convert(varbinary(max), string_agg(convert(nvarchar(max), nchar(n)), N'')) from n where n >= 160 and n not between 55296 and 63743 and convert(varbinary(4), convert(nvarchar(4), convert(varchar(4), nchar(n) collate database_default))) = convert(varbinary(2), nchar(n))) end as held`;
const characters = /* @__PURE__ */ new WeakMap<object, { answer: ReadonlySet<string> | undefined }>();
/** The characters past ASCII that the code page of the database `c` runs on holds, or undefined for UTF-8, which holds them all. */
const charactersOf = (c: AnyClient): Promise<ReadonlySet<string> | undefined> =>
  oncePerPool(characters, c, async () => {
    const held = (await ask(c.request(), HELD)).recordset?.[0]?.[0];
    return held ? new Set(new (globalThis as any).TextDecoder("utf-16le").decode(held) as string) : undefined;
  });
