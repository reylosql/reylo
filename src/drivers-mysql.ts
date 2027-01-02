// MySQL's drivers on a statement the build resolved (src/statement.ts). Each takes its decoding
// choices per query, laid over the app's without changing them, and hands every value over in a
// form that loses nothing: a BIGINT as a BigInt, a DECIMAL, a date and a JSON document as their
// text, a GEOMETRY as its bytes. The statement's own readers do the rest (src/mysql-values.ts).
import { columnNames, refuseAt, rowBy, rowsOf, sent, take, type Bound, type Driver, type Read, type Statement } from "./statement.ts";
import { describesColumns } from "./bun-version.ts";
import { atEnd } from "./sqlcommenter.ts";
import { going } from "./cancel.ts";
import { DecodeError, utf8 } from "./values.ts";
import { readBigInteger, readDocument, readTimestamp } from "./mysql-values.ts";
import type { AnyClient } from "./definition.ts";
import { inlined, typedLiteral } from "./mysql-literals.ts";

type Q = Statement<"mysql">;

/** The protocol's column types, which a result's fields and a statement's `oids` name. A LONGLONG among the latter is a column that may be a BIGINT by the values bound. */
export const TIMESTAMP = 7, LONGLONG = 8, DATE = 10, TIME = 11, DATETIME = 12, JSON_TYPE = 245, GEOMETRY = 255;

/** A result's column: its name, its protocol type, and how many fraction digits its times are to be written with, where the driver writes another number of them. `table` is the one it is read from, empty for an expression, and left out by a client that says nothing of it. `text` gives the form the other drivers do of a value this one converted. */
export type Field = { readonly name: string; readonly type: number; readonly digits?: number; readonly table?: string | undefined; readonly text?: Read };

/** Each type's own reader, for a statement defined by hand without its columns. */
const BY_TYPE: Readonly<Record<number, Read>> = /* @__PURE__ */ (() => ({ [LONGLONG]: readBigInteger, [DATETIME]: readTimestamp, [TIMESTAMP]: readTimestamp, [JSON_TYPE]: readDocument }))();

/** A time's text with `digits` of fraction: the zeros a driver dropped written back, and those it added left off. */
function fraction(text: string, digits: number): string {
  const [whole, part = ""] = text.split(".");
  return digits ? `${whole}.${part.slice(0, digits).padEnd(digits, "0")}` : whole!;
}

/** Whether a column may hold a type that takes a conversion of Reylo's own: one the statement names, or any where it names none. */
export const holds = (q: Q, ...types: number[]) => !q.row || q.oids?.some((t) => types.includes(t!)) === true;

/** Whether a column's name is the text of an expression that holds a placeholder: MySQL names one with no alias after its own text, where a driver may have written the value. */
const holdsValue = (q: Q, name: string): boolean => [...name.matchAll(/\?/g)].some((m) => (q.marks ? q.marks.some(([start]) => q.sql.startsWith(name, start - m.index)) : q.params.length > 0));

/**
 * The names of a result's columns, each expression with no alias under the statement's own. MySQL
 * may keep a space after one's name (`true ` in `select true , 1`), Vitess, in front of a
 * PlanetScale database, writes it again its own way (`COUNT( * )` as `count(*)`), and a value a
 * driver writes into the text is part of it. A column of a table is none of them, whatever its name.
 */
function namesOf(q: Q, fields: readonly Field[]): readonly string[] {
  const mine = columnNames(q), names = fields.map((f) => f.name);
  const lost = mine.filter((n) => !names.includes(n)), valued = lost.filter((n) => holdsValue(q, n));
  if (!lost.length || (mine.length === names.length && mine.every((n, i) => n === names[i] || valued.includes(n)))) return lost.length ? mine : names;
  const plain = (name: string, { table }: Field) => (table === "" ? name.replace(/\s/g, "").toLowerCase() : name.trimEnd());
  let free = fields.flatMap((f, i) => (f.table || mine.includes(f.name) ? [] : [i]));
  const take = (i: number, n: string) => ((names[i] = n), (free = free.filter((x) => x !== i)));
  for (const n of lost) {
    const i = free.find((i) => plain(names[i]!, fields[i]!) === plain(n, fields[i]!));
    if (i !== undefined) take(i, n);
  }
  const left = valued.filter((n) => !names.includes(n));
  if (left.length && left.length !== free.length) throw new DecodeError(`The result's columns have changed since the statement was built, and this driver writes each value into its text, so that "${left[0]}" is now named after the value and can't be told from the others: give it an alias, or build the statement again.`);
  [...free].forEach((i, k) => left[k] !== undefined && take(i, left[k]!));
  return names;
}

/**
 * The rows, each value first read by its column's type where only that says what it is: a BIGINT
 * of an expression whose type the bound value decides (`:n + 1`), and a time's fraction digits.
 */
export function read(q: Q, rows: unknown[][], fields: readonly Field[], parsed?: boolean): unknown[] {
  if (!rows.length) return [];
  // mariadb 2's callback pool describes no column, which a statement that lists its own never needs.
  if (!fields.length && !q.row) throw new TypeError("This client names no column of its result: pass one of the driver's promise API, or give the query its `columns`.");
  const from = fields.map(({ type, digits = 7, text }): Read | undefined => {
    if (type === LONGLONG) return readBigInteger;
    const timed = type === DATETIME || type === TIMESTAMP;
    if (!timed && (type !== TIME || digits >= 7)) return text;
    return (v, name) => {
      if (text) v = text(v, name);
      if (typeof v !== "string") return v;
      if (digits < 7) v = fraction(v, digits);
      return timed ? readTimestamp(v, name) : v;
    };
  });
  return rowsOf(q, rows, fields.length ? namesOf(q, fields) : undefined, false, parsed, q.row ? undefined : { row: rowBy(q, fields.map((f) => f.name)), read: fields.map((f) => BY_TYPE[f.type]) }, from);
}

// ---------------------------------------------------------------------------------------------
// mysql2

type Cast = { type: string; string(encoding: string): string | null; buffer(): Uint8Array | null };

/** A JSON document as its text, a DECIMAL too, which the app's settings would make a number, and a GEOMETRY as its bytes. */
export const castMysql2 = (f: Cast, next: () => unknown): unknown => (/DECIMAL|JSON/.test(f.type) ? f.string("utf8") : f.type === "GEOMETRY" ? f.buffer() : next());

/** What every query asks of mysql2, laid over the app's settings: a BIGINT and a date as text, and each row by place. */
export const MYSQL2 = { supportBigNumbers: true, bigNumberStrings: true, dateStrings: true, rowsAsArray: true, nestTables: false };

/** The client a mysql2 callback pool or connection runs on: its promise() wrapper, on the same connection. */
export const promised = (c: AnyClient): AnyClient => (typeof c.promise === "function" ? c.promise() : c);
/** The app's settings, where mysql2 shows them. */
export const settings = (m: AnyClient): Record<string, any> | undefined => m.pool?.config?.connectionConfig ?? m.connection?.config;

export const isMysql2 = (c: AnyClient) => typeof c.execute === "function" && typeof c.query === "function" && typeof c.batch !== "function";

/** What a statement was prepared with, by its text: the type of the first value at each place, and each other mix of types. */
const prepared = /* @__PURE__ */ new Map<string, { readonly first: string[]; readonly mixes: Set<string> }>();
/** The characters of text it still has room for. */
let room = 4_000_000;
const typeOf = (v: unknown): string => (typeof v === "number" || typeof v === "bigint" || typeof v === "boolean" ? typeof v : v instanceof Date ? "date" : "text");

/**
 * The text to prepare for a statement with these values. A statement is prepared once for each mix of
 * types its values have: the first has the text as it is, and another a comment that names the types
 * it has instead. A null is of every type. Past 64 mixes the rest share one, since a server holds
 * only so many statements.
 */
export function preparedText(sql: string, values: readonly unknown[], type = typeOf): string {
  if (!values.length) return sql;
  let seen = prepared.get(sql);
  if (!seen && (room -= sql.length) > 0) prepared.set(sql, (seen = { first: [], mixes: new Set() }));
  let mix = "";
  values.forEach((v, i) => {
    if (v == null) return;
    const own = type(v);
    if (!seen || (seen.first[i] ??= own) !== own) mix += `${mix && ", "}${i + 1} ${own}`;
  });
  if (!mix) return sql;
  if (seen && !seen.mixes.has(mix)) seen.mixes.size < 64 ? seen.mixes.add(mix) : (mix = "mixed");
  // With no space before it: MySQL names a column that has no name by the text up to it.
  return atEnd(sql, `/* ${mix} */`);
}

/** Of a query's options: the statement as the app has it, where another text is sent. */
export const WRITTEN: unique symbol = Symbol("reylo.written");
/** A statement as it is prepared, which the log gives as it was written. */
export const asPrepared = <T extends { sql: string }>(how: T, values: readonly unknown[]): T => {
  const sql = preparedText(how.sql, values);
  return sql === how.sql ? how : { ...how, sql, [WRITTEN]: { sql: how.sql, values } };
};

/** mysql2's pools and connections, from its promise and its callback API. */
export const mysql2: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a mysql2 pool or connection",
  is: isMysql2,
  run: (c, q, bound) => onMysql2(promised(c), q, bound),
};

async function onMysql2(m: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  if (bound.wide) refuseAt(q, bound.wide[0]!, "a BIT holding 2^53 or more, which mysql2 binds as its digits, and MySQL stores those in a BIT as text or reads them rounded. Pass the bits in a structured parameter (`:p::rows(b bit(64))`), whose JSON MySQL reads as an integer, or run the statement on mariadb.");
  const config = settings(m);
  // From 3.25, whose settings hold `noBackslashEscapes`, a query turns the app's own conversions
  // off, and a time keeps its fraction's zeros. An earlier one is never passed them: it keys the
  // parser every pool shares by the query's value, and builds it from the app's.
  const current = config?.noBackslashEscapes !== undefined;
  const cast = !current || typeof config.typeCast === "function" || holds(q, GEOMETRY);
  const signal = take(q, bound, true);
  const text = sent(q, bound.text), how = asPrepared(
    { sql: text, ...MYSQL2, ...(current && { decimalNumbers: false, jsonStrings: true }), typeCast: cast ? castMysql2 : true, ...(columnNames(q).includes("__proto__") && { disableEval: true }), ...(signal && { signal }) },
    bound.values,
  );
  try {
    const [rows, fields] = await m.execute(how, bound.values);
    return mysql2Rows(q, rows, fields, current);
  } catch (error: any) {
    if (error?.sql === how.sql) error.sql = text;
    throw refusesPrepares(error) ? new Error("This server takes no prepared statement, as Cloudflare Hyperdrive takes none: import reylo from reylo/adapters/mysql2-hyperdrive, which writes each value into the statement.", { cause: error }) : error;
  }
}

/** mysql2's rows, a statement's that returns none being an object of its counts. `whole` says each time has its column's fraction digits. */
export const mysql2Rows = (q: Q, rows: unknown, fields: { name: string; columnType: number; decimals: number; orgTable?: string | undefined }[] = [], whole: boolean) =>
  read(q, Array.isArray(rows) ? rows : [], (fields ?? []).map((f) => ({ name: f.name, type: f.columnType, table: f.orgTable, ...(!whole && f.decimals < 7 && { digits: f.decimals }) })));

/** Whether an error is the server's refusal of a prepared statement, by its own message up to the first quote: past it stand the statement and the values. */
export const refusesPrepares = (e: any): boolean => /^[^'"]*\bCOM_STMT_PREPARE\b/.test(e?.sqlMessage ?? e?.message);

// ---------------------------------------------------------------------------------------------
// mariadb

/** What every query asks of mariadb, laid over the app's settings: a BIGINT as a BigInt (mariadb 2's `supportBigInt`), a DECIMAL, a date and a document as text, and each row by place. */
export const MARIADB = { bigIntAsNumber: false, decimalAsNumber: false, supportBigNumbers: false, bigNumberStrings: true, supportBigInt: true, checkNumberRange: false, dateStrings: true, jsonStrings: true, autoJsonMap: false, bitOneIsBoolean: false, rowsAsArray: true, nestTables: false, metaAsArray: false, namedPlaceholders: false };
/** mariadb's own reading, but for a GEOMETRY's bytes and, on mariadb 2, a document's text. */
const castMariadb = (f: { type: string; string(): unknown; buffer(): unknown }, next: () => unknown) => (f.type === "GEOMETRY" ? f.buffer() : f.type === "JSON" ? f.string() : next());

/** A mariadb call's answer: its promise API returns a promise, and its callback API hands the result over, its columns beside the rows. */
export const answer = (call: (done: (error: unknown, rows?: any, meta?: unknown) => void) => any): Promise<any> =>
  new Promise((resolve, reject) => {
    call((error, rows, meta) => (error ? reject(error) : (meta && Array.isArray(rows) && !("meta" in rows) && Object.assign(rows, { meta }), resolve(rows))))?.then?.(resolve, reject);
  });

export const isPool = (c: AnyClient) => typeof c.getConnection === "function" && typeof c.release !== "function";
export const isMariadb = (c: AnyClient) => typeof c.batch === "function" && typeof c.query === "function" && typeof c.unsafe !== "function";

/** The options of a statement's run on mariadb. A typeCast takes its slower path for every value, so only a statement that needs one passes it. */
export const mariadbOptions = (c: AnyClient, q: Q, sql: string) => ({ sql, ...MARIADB, typeCast: holds(q, GEOMETRY) || (typeof c.execute !== "function" && holds(q, JSON_TYPE)) ? castMariadb : undefined });

type MariadbField = { columnType: number; scale?: number; name: string | (() => string); orgTable?: () => string };
/** mariadb's rows. Its execute() (`prepared`) writes a time with six fraction digits, or none where they are zeros. A SET is an array of its members. */
export const mariadbRows = (q: Q, rows: any, prepared: boolean): unknown[] =>
  read(
    q,
    Array.isArray(rows) ? rows.map((row: unknown[]) => row.map((v) => (Array.isArray(v) ? v.join(",") : v))) : [],
    (rows?.meta ?? []).map((f: MariadbField) => ({ name: typeof f.name === "function" ? f.name() : f.name, type: f.columnType, table: f.orgTable?.(), ...(prepared && (f.scale ?? 0) < 7 && { digits: f.scale ?? 0 }) })),
  );

type Buffers = { Buffer?: { isBuffer(v: unknown): boolean; from(buffer: ArrayBufferLike, offset: number, length: number): Uint8Array } };
/** A value as execute() binds it: mariadb before 3.5.6 writes bytes that are no Buffer as JSON, and it throws inside its encoder on a BigInt below -2^63, which goes as its digits. */
const mariadbValue = (v: unknown): unknown => {
  const { Buffer } = globalThis as Buffers;
  return v instanceof Uint8Array && Buffer && !Buffer.isBuffer(v) ? Buffer.from(v.buffer, v.byteOffset, v.byteLength) : typeof v === "bigint" && v < -(2n ** 63n) ? String(v) : v;
};

/** The text mariadb prepares for a statement, where it binds a whole number of 32 bits as an INT, and any other number as a DOUBLE. */
export const mariadbText = (q: Q, bound: Bound): string => preparedText(sent(q, bound.text), bound.values, (v) => (Number.isInteger(v) && (v as number) >= -(2 ** 31) && (v as number) < 2 ** 31 - 1 ? "integer" : typeOf(v)));

/** mariadb's pools and connections, from its promise and its callback API. */
export const mariadb: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a mariadb pool or connection",
  is(c) {
    if (isMariadb(c) && typeof c.execute !== "function") throw new TypeError("This mariadb has no execute(): Reylo takes mariadb 3 or later, or an earlier one through reylo/adapters/mariadb-hyperdrive, which writes each value into the statement.");
    return isMariadb(c);
  },
  async run(c, q, bound) {
    try {
      return mariadbRows(q, await answer((done) => c.execute(mariadbOptions(c, q, mariadbText(q, bound)), bound.values.map(mariadbValue), done)), true);
    } catch (error) {
      throw refusesPrepares(error) ? new Error("This server takes no prepared statement, as Cloudflare Hyperdrive takes none: import reylo from reylo/adapters/mariadb-hyperdrive, which writes each value into the statement.", { cause: error }) : error;
    }
  },
};

// ---------------------------------------------------------------------------------------------
// PlanetScale

/** @planetscale/database's Client, Connection and transaction, whose execute() writes each value into the statement at the placeholders its own scan finds. */
export const planetscale: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a @planetscale/database client, connection or transaction",
  is: (c) => typeof c.execute === "function" && typeof c.query !== "function",
  run(c, q, bound) {
    // It reads every string as a session of the default sql_mode does: under another, it could write a value where the build found a string.
    if (q.sqlMode && bound.values.length && (!q.sqlMode.backslashEscapes || q.sqlMode.ansiQuotes)) throw new Error("This statement's strings were read under a sql_mode with NO_BACKSLASH_ESCAPES or ANSI_QUOTES when it was built, and @planetscale/database reads them without either, so it could write a value inside a string. Build against a server whose sql_mode has neither, or run the statement through mysql2.");
    // It writes an array as a list of values.
    bound.values.forEach((v, i) => Array.isArray(v) && refuseAt(q, i, "an array, which @planetscale/database writes into the statement as a list of values. Pass one value, or the array's JSON text."));
    // It writes text in quotes, as which MySQL reads no DECIMAL and no TIME, so those go in here.
    const { marks } = bound, rest: unknown[] = [];
    const text = marks && (bound.decimals || bound.times) ? inlined(bound.text, marks, bound.values, (v, i) => typedLiteral(v, i, bound) ?? (rest.push(v), "?")) : (rest.push(...bound.values), bound.text);
    return c.execute(sent(q, text), rest, { as: "array", cast: castPlanetscale }).then(
      (r: { rows: unknown[][]; fields: { name: string; type: string; orgTable?: string | null }[] }) => read(q, r.rows, r.fields.map((f) => ({ name: f.name, type: PLANETSCALE[f.type] ?? 0, table: f.orgTable ?? "" }))),
      (error: unknown) => {
        throw /^Query parameters are not supported/.test((error as Error)?.message) ? new TypeError("@planetscale/database 2.0 binds no parameters: use its 1.x line, or mysql2 on PlanetScale's MySQL endpoint.", { cause: error }) : error;
      },
    );
  },
};

const PLANETSCALE: Readonly<Record<string, number>> = { INT64: LONGLONG, UINT64: LONGLONG, DATETIME, TIMESTAMP, JSON: JSON_TYPE };
/** Each value from a string that holds a character for every byte of it: a number, its text, or its bytes. */
const castPlanetscale = (f: { type: string; charset?: number }, v: string | null): unknown => {
  if (v === null || v === undefined || /^(U?INT64|DATE|TIME|DATETIME|TIMESTAMP|DECIMAL)$/.test(f.type)) return v;
  if (/^(U?INT\d|YEAR|FLOAT)/.test(f.type)) return Number(v);
  const bytes = Uint8Array.from(v, (c) => c.charCodeAt(0));
  return f.charset === 63 && f.type !== "JSON" ? bytes : utf8(bytes);
};

// ---------------------------------------------------------------------------------------------
// Bun.sql

/** Bun.sql over MySQL, which converts the values itself, a date to a Date and a document to its value. */
export const bunMysql: Driver<"mysql"> = {
  dialect: "mysql",
  label: "a Bun.sql client",
  is: (c) => typeof c.unsafe === "function" && typeof c.commitDistributed === "function",
  run: onBun,
};

async function onBun(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  const query = c.unsafe(sent(q, bound.text), bound.values);
  // Before 1.4.4 Bun names a result's columns only as each row's keys.
  const byName = !q.row || !describesColumns();
  const result = await going(byName ? query : query.values());
  if (!Array.isArray(result) || !result.length) return [];
  // From 1.4.4 it describes each column, a DATETIME's length telling its fraction digits.
  const columns = (result as { columns?: { name: string; type: number; length?: number }[] }).columns;
  const names = byName ? Object.keys(result[0]) : (columns?.map((f) => f.name) ?? columnNames(q));
  const mine = columnNames(q);
  const fields = Array.from(names, (name = "", i) => {
    const own = byName ? columns?.findLast((f) => f.name === name) : columns?.[i];
    const declared = q.oids?.[mine.includes(name) ? mine.lastIndexOf(name) : i] ?? 0;
    // Undescribed, a column that may be a BIGINT is one where its value came as digits: a number may be a DOUBLE.
    const type = own?.type ?? (declared === LONGLONG ? 0 : declared);
    const digitsOnly = !own && declared === LONGLONG;
    const text: Read = (v, name) => (v instanceof Date ? dateText(v, type === DATE, name) : digitsOnly && typeof v === "string" ? readBigInteger(v, name) : v);
    return { name, type, text, ...((type === DATETIME || type === TIMESTAMP) && own?.length !== undefined && { digits: Math.min(Math.max(own.length - 20, 0), 6) }) };
  });
  return read(q, Array.from(result as any[], (row) => fields.map(({ name }, i) => row[byName ? name : i])), fields, true);
}

/** A Date Bun.sql read as UTC, back to the server's text. */
function dateText(d: Date, day: boolean, name: string): string {
  if (Number.isNaN(d.getTime())) throw new DecodeError(`Column "${name}": Bun.sql returned an Invalid Date, as it does for a date with a zero month or day and for one after 13 September 275760. Reylo refuses it rather than return a wrong value.`);
  const text = d.toISOString().replace("Z", "");
  return day ? text.slice(0, text.indexOf("T")) : text.replace(/\.?0+$/, "");
}
