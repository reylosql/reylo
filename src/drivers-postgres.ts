// Postgres's drivers on a statement the build resolved (src/statement.ts). Each hands over every
// value as the server's text, whatever parsers the app set up, and the statement's own readers turn
// it into the column's value. A driver never mutates the app's client or changes its other queries.
import { appPackage } from "./app-package.ts";
import { BUN_BINARY, binaryText, floatText } from "./bun-binary.ts";
import { describesColumns } from "./bun-version.ts";
import { checkedOut, going, whileRunning } from "./cancel.ts";
import { EFFECT_SQL, type AbortSignal, type AnyClient, type EffectSql } from "./definition.ts";
import type { Load } from "./postgres-live.ts";
import { textOf } from "./postgres-values.ts";
import { columnNames, oneValue, retyped, rowBy, rowsOf, sent, take, type Batcher, type Bound, type Driver, type Read, type Statement } from "./statement.ts";
import { DecodeError, postgresYear, readBool, readNumber, utf8 } from "./values.ts";

type Q = Statement<"postgres">;
type Texts = (string | null)[][];
/** A result's column. `text` gives the server's text of a value the client converted, or gave as its bytes. */
type Field = { readonly name: string; readonly dataTypeID: number; readonly text?: Read };

const keepText = (x: string) => x;
/** A decoder table that keeps every value its text, whatever the app registered. */
export const asText = { getTypeParser: () => keepText };

const refuseClient = () =>
  new TypeError("Reylo reads each value from the server's text, and this pg client gives none: it is pg-native, has binary: true or converts values itself. Pass pg's own Client or Pool, with binary off.");

/** A result's rows from each value's text: read as the statement's columns are, or as the live database says where the build can't. `renamed` says the client may name a column otherwise than the server does, and `parsed` that it read each document itself, so that its digits are no longer the server's. */
export async function fromTexts(q: Q, rows: unknown[][], fields: readonly Field[], key: object, load: Load, bound: Bound, renamed = false, parsed = false): Promise<unknown[]> {
  const changed = retypedColumns(q, fields);
  if (changed.length) retyped(q, bound, changed);
  if (!rows.length) return [];
  const live = await q.live?.(q, key, fields.map((f) => ({ name: f.name, oid: f.dataTypeID })), load);
  return rowsOf(q, rows, fields.map((f) => f.name), renamed, parsed, live, fields.map((f) => f.text));
}

/** Every value of a result as its text, which the catalog's own are read from. */
const allTexts = ({ rows, fields }: { rows: unknown[][]; fields: readonly Field[] }): Texts => rows.map((row) => row.map((v, i) => (v === null || v === undefined ? null : (fields[i]!.text!(v, fields[i]!.name) as string))));

/** The types each read alike: a column that moves among one's oids keeps its value. */
const ALIKE = [[21, 23, 26], [700, 701], [114, 3802], [1005, 1007, 1028], [1021, 1022], [199, 3807]];

/** The columns `q` converts whose built-in type is not the one it was built with, by name: a migration retyped them. A client that names no type (0) says nothing of one. */
const retypedColumns = (q: Q, fields: readonly Field[]): string[] =>
  !q.oids
    ? []
    : columnNames(q).flatMap((name, i) => {
        const oid = q.oids![i];
        const now = (fields[i]?.name === name ? fields[i] : fields.findLast((f) => f.name === name))?.dataTypeID;
        return !oid || !now || now === oid || now >= 10000 || ALIKE.some((types) => types.includes(oid) && types.includes(now)) ? [] : [name!];
      });

/** Runs a statement whose client asks its types for each column's parser, as pg's family does: one that never asks converts values itself, and is refused. */
async function asking(q: Q, bound: Bound, key: object, load: Load, run: (types: object) => Promise<{ rows: Texts; fields?: Field[] }>): Promise<unknown[]> {
  let asked = false;
  const { rows, fields = [] } = await run({
    getTypeParser(_oid: number, format?: string) {
      asked = true;
      if (format !== undefined && format !== "text") throw refuseClient();
      return keepText;
    },
  });
  if (fields.length && !asked) throw refuseClient();
  return fromTexts(q, rows, fields, key, load, bound);
}

/** pg's own Pool, whose clients Reylo checks out itself: not Neon's or @vercel/postgres's, whose clients go over a WebSocket (`neonConfig`), nor one a wrapper replaced query() or connect() on, nor one in pipeline mode, where a cancel may stop another statement. */
export function ownPool(c: AnyClient): boolean {
  const base = (key: string) => {
    let found: AnyClient | undefined;
    for (let p = Object.getPrototypeOf(c); p && p !== Object.prototype; p = Object.getPrototypeOf(p)) if (Object.hasOwn(p, key)) found = p;
    return found?.[key];
  };
  const proto = c.Client?.prototype;
  return typeof c.idleCount === "number" && typeof proto?.getTypeParser === "function" && !("neonConfig" in proto) && !c.options?.pipeline && c.query === base("query") && c.connect === base("connect");
}

/** Resolves once `client` has run every statement queued on it, and rejects if its connection ends first. */
export const idle = (client: AnyClient): Promise<void> =>
  new Promise((resolve, reject) => {
    if (client.readyForQuery === true) return resolve();
    const settle = (error?: unknown) => {
      if (error === undefined && client.readyForQuery !== true) return;
      client.off("drain", drain).off("error", lost).off("end", lost);
      error === undefined ? resolve() : reject(error);
    };
    const drain = () => settle();
    const lost = (error?: unknown) => settle(error ?? new Error("Connection terminated"));
    client.on("drain", drain).on("error", lost).on("end", lost);
  });

/** Gives a client back once it is idle, a `connect` listener's own statements included, or destroyed if its connection ends first. */
export const giveBack = (client: AnyClient) => void idle(client).then(() => client.release(), () => client.release(true));

/** Asks the server to stop what `client` runs, as pg's Client#cancel does, on a connection made as the pool makes its clients', which needs no free slot or sign-in. */
export function cancelPg(pool: AnyClient, client: AnyClient): AnyClient {
  const cancel = new pool.Client(pool.options).connection as AnyClient;
  cancel.on("error", () => {}).on("connect", () => cancel.cancel(client.processID, client.secretKey));
  if (typeof client.host === "string" && client.host.startsWith("/")) cancel.connect(`${client.host}/.s.PGSQL.${client.port}`);
  else cancel.connect(client.port, client.host);
  return cancel;
}

/**
 * Runs `send` on a client of the pool's checked out for it alone, which Postgres's cancel request
 * stops when the signal aborts: the request stops whatever the connection runs when it lands, so
 * the statement goes once the client is idle, and the client is destroyed after one. pg settles a
 * statement only once the server has answered, so a write the cancel came too late for resolves.
 */
async function onOwnClient<T>(pool: AnyClient, signal: AbortSignal, send: (client: AnyClient) => Promise<T>): Promise<T> {
  const client = await checkedOut<AnyClient>(pool.connect(), signal, giveBack);
  let cancel: AnyClient | undefined;
  let failed = false;
  const fail = () => void (failed = true);
  client.on("error", fail).on("end", fail);
  try {
    await checkedOut(idle(client), signal, () => {});
    if (signal.aborted) throw signal.reason;
    const running = send(client);
    running.catch(fail);
    return await whileRunning(running, signal, () => void (cancel = cancelPg(pool, client)));
  } finally {
    cancel?.stream?.destroy?.();
    client.off("error", fail).off("end", fail);
    failed || cancel ? client.release(true) : giveBack(client);
  }
}

/** pg's Client, PoolClient and Pool, and Neon's and @vercel/postgres's, which are pg's shape. */
export const pg: Driver<"postgres"> = {
  dialect: "postgres",
  label: "a pg Pool or Client",
  is: (c) => typeof c.query === "function" && (typeof c.getTypeParser === "function" || isPgPool(c)),
  run: onPg,
};
export const isPgPool = (c: AnyClient) => typeof c.connect === "function" && typeof c.Client === "function";

/** Refuses a pg client that reads values as bytes, before anything is sent: a write would have committed before its rows could not be read. */
export function readsText(c: AnyClient): void {
  if (isPgPool(c) ? c.options?.binary || c.Client.prototype?._hasActiveQuery : c.binary || (c.native && typeof c.native === "object")) throw refuseClient();
}
export const pgLoad = (c: AnyClient): Load => async (text) => (await c.query({ text, rowMode: "array", types: asText })).rows;

async function onPg(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  readsText(c);
  const query = (types: object) => ({ text: sent(q, bound.text), values: bound.values, rowMode: "array", types });
  const signal = bound.signal && ownPool(c) ? take(q, bound, false) : undefined;
  return asking(q, bound, c, pgLoad(c), (types) => (signal ? onOwnClient(c, signal, (own) => own.query(query(types))) : c.query(query(types))));
}

/**
 * postgres.js, whose clients, transactions, savepoints and reserved connections have typed(). It
 * types a value by its JavaScript type or by what the server described, and a date by `new Date()`,
 * so every parameter goes as the text Postgres reads, declared `unknown` (705), which the server
 * reads as the parameter's type, but for one a query defined by hand gives no type, which is the
 * driver's to write. From 4.2 a query takes parsers of its own and leaves the app's
 * `transform` out; before, `.raw()` hands over each value's bytes.
 */
export const postgresJs: Driver<"postgres"> = {
  dialect: "postgres",
  label: "a postgres.js client",
  is: (c) => typeof c.unsafe === "function" && typeof c.typed === "function" && typeof c.commitDistributed !== "function",
  run: onPostgresJs,
};

type JsRows = Texts & { columns?: { name: string; type: number }[] | null };
const ownParsers = (pending: AnyClient) => typeof pending.parsers === "function" && typeof pending.transform === "function" && typeof pending.values === "function";

async function onPostgresJs(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  // Prepared, as postgres.js prepares its own queries: its unsafe() prepares nothing by default. A client made with `prepare: false` still prepares nothing.
  const text = sent(q, bound.text);
  const start = (on: AnyClient): AnyClient => on.unsafe(text, bound.values.map((v, i) => (bound.given?.includes(i) ? v : c.typed(textOf(v), 705))), { prepare: true });
  const pending = start(c);
  if (typeof pending?.raw !== "function") throw new TypeError("Reylo cannot read this client's results: its unsafe() returns no postgres.js query, whose raw() hands over the server's text.");
  // 4.2 cancels on its signal(). On a pool the statement runs on a connection reserved for it alone, since a cancel stops whatever the connection runs when it lands.
  const signal = typeof pending.signal === "function" && ownParsers(pending) ? take(q, bound, false) : undefined;
  if (!signal) return await jsRows(c, c, q, bound, pending);
  if (typeof c.reserve !== "function") return await jsRows(c, c, q, bound, pending.signal(signal));
  const reserved = await c.reserve().signal(signal);
  try {
    return await jsRows(c, reserved, q, bound, start(reserved).signal(signal));
  } finally {
    await reserved.release();
  }
}

/** A postgres.js query's rows, each value the server's text. */
export async function jsTexts(query: AnyClient): Promise<JsRows> {
  if (ownParsers(query)) return await going(query.values().parsers(() => keepText).transform(false));
  const raw = await going(query.raw());
  for (const row of raw) {
    // A row transform runs on `.raw()` rows too, and may leave them no array of each value's bytes.
    if (!Array.isArray(row) || row.some((v) => v !== null && !(v instanceof Uint8Array))) throw new TypeError("Reylo cannot read this postgres.js client's rows: its transform.row rewrites every row. Run Reylo's queries on a postgres() instance without transform.row, or on postgres.js 4.2 or later.");
    for (let i = 0; i < row.length; i++) row[i] &&= utf8(row[i]);
  }
  return raw;
}

/** postgres.js's own reader of an int2, int4 or oid column, and of a bool, which read the bytes without making a string of them. `src/postgres.ts` says which they are: an app may have set its own on a client it made. */
let natives: { readonly number?: unknown; readonly bool?: unknown } = {};
export const setNatives = (own: typeof natives): void => void (natives = own);
const INTEGERS = new Set([21, 23, 26]);

type Direct = { readonly names: readonly string[]; readonly reader: (column: { name: string; type: number; parser: unknown }) => unknown; /** Whether a value of the statement's has ever been refused. */ failed?: boolean };
/** A value a reader refused, in its row until the result is whole: thrown as postgres.js reads it, the error would undo a transaction that caught it. */
class Refused {
  readonly error: unknown;
  constructor(error: unknown) {
    this.error = error;
  }
}
/** How postgres.js reads each statement's rows, or null for one whose rows are no plain objects of their columns. A statement keeps its readers, since postgres.js compiles a row's reader once for each set of them. */
const directs = /* @__PURE__ */ new WeakMap<Q, Direct | null>();
function directOf(q: Q): Direct | null {
  // A filter makes a statement of its own at each call, which selects what its base does and reads it alike.
  if (q.composed && !q.names) q = q.composed.base as Q;
  let known = directs.get(q);
  if (known !== undefined) return known;
  const names = columnNames(q), own: unknown[] = [];
  const refusing = (read: Read, name: string) => (text: string) => {
    try {
      return read(text, name);
    } catch (error) {
      known!.failed = true;
      return new Refused(error);
    }
  };
  known = !q.row || q.live || q.count === 0 || q.names || oneValue(q) || names.includes("__proto__") ? null : {
    names,
    reader({ name, type, parser }) {
      const at = names.lastIndexOf(name), read = q.read?.[at];
      if (!read) return null;
      if (natives.number && parser === natives.number && read === readNumber && INTEGERS.has(type)) return parser;
      if (natives.bool && parser === natives.bool && read === readBool && type === 16) return parser;
      return (own[at] ??= refusing(read, name));
    },
  };
  directs.set(q, known);
  return known;
}

/** The rows of a statement in one pass: postgres.js builds each as an object of its columns by their names, with Reylo's own readers. A migration may have moved, dropped or added one since the build, which the result's names tell. */
async function jsObjects(q: Q, bound: Bound, pending: AnyClient, direct: Direct): Promise<unknown[]> {
  const { names, reader } = direct;
  const rows: any = await going(pending.parsers(reader).transform(false));
  const columns: { name: string; type: number }[] = rows.columns ?? [];
  const changed = retypedColumns(q, columns.map((f) => ({ name: f.name, dataTypeID: f.type })));
  if (changed.length) retyped(q, bound, changed);
  if (direct.failed) for (const row of rows) for (const name of names) if (row[name] instanceof Refused) throw row[name].error;
  if (!rows.length || (names.length === columns.length && names.every((name, i) => name === columns[i]!.name))) return Array.from(rows);
  if (!names.some((name) => columns.some((f) => f.name === name))) throw new DecodeError(`The result has none of the statement's columns (${names.join(", ")}): it has ${columns.map((f) => f.name).join(", ")}.`);
  return Array.from(rows, (row: any) => q.row!(names.map((name) => (Object.hasOwn(row, name) ? row[name] : undefined))));
}

async function jsRows(c: AnyClient, on: AnyClient, q: Q, bound: Bound, pending: AnyClient): Promise<unknown[]> {
  const direct = !bound.given && ownParsers(pending) && directOf(q);
  if (direct) return jsObjects(q, bound, pending, direct);
  const rows = await jsTexts(pending), { fields, renamed } = jsFields(c, q, pending, rows);
  return fromTexts(q, rows, fields, c, async (sql) => await jsTexts(on.unsafe(sql)), bound, renamed);
}

/** The columns of `query`'s result, by the statement's names. Before 4.2 a `transform.column` renames them, and the statement's names are found under it, first in their own places. A transaction shows no options, so there any may be `renamed`. */
export function jsFields(c: AnyClient, q: Q, query: AnyClient, { columns }: JsRows): { fields: Field[]; renamed: boolean } {
  const own = ownParsers(query), rename = own ? undefined : c.options?.transform?.column?.from;
  const mine = rename ? columnNames(q) : [];
  const names = new Map(mine.filter((n, i) => rename(n) !== columns?.[i]?.name).map((n) => [rename(n), n]));
  return {
    fields: (columns ?? []).map((f, i) => ({ name: mine[i] !== undefined && rename(mine[i]) === f.name ? mine[i] : (names.get(f.name) ?? f.name), dataTypeID: f.type })),
    renamed: !own && !c.options,
  };
}

/** An HTTP client's options for each value as its text: Neon's neon(), whose rows a transaction() reads only once the server has committed. */
const neonOptions = (types: object, signal?: AbortSignal) => ({ arrayMode: true, fullResults: true, types, ...(signal ? { fetchOptions: { signal } } : {}) });
// A function with unsafe() and no query() is a wrapper around postgres.js or Bun.sql, and one with
// raw() a Knex instance, whose call starts a query builder: never Neon's.
const isNeon = (c: AnyClient) => typeof c === "function" && typeof c.transaction === "function" && typeof c.typed !== "function" && typeof c.commitDistributed !== "function" && (typeof c.query === "function" || (typeof c.unsafe !== "function" && typeof c.raw !== "function"));
/** From 1.0 neon()'s query(text, values, options); before, the function itself, which sends a Buffer as JSON, so binary data goes as its hex text. */
const askNeon = (c: AnyClient, text: string, values: unknown[], options: object): any => (typeof c.query === "function" ? c.query(text, values, options) : c(text, values.map((v) => (v instanceof Uint8Array ? textOf(v) : v)), options));
const neonLoad = (c: AnyClient): Load => async (text) => (await askNeon(c, text, [], neonOptions(asText))).rows;

/** Neon's neon() function. */
export const neon: Driver<"postgres"> = {
  dialect: "postgres",
  label: "Neon's neon() function",
  is: isNeon,
  run(c, q, bound) {
    // Its HTTP request rejects the moment the signal aborts, before the database answers.
    const signal = take(q, bound, true);
    return asking(q, bound, c, neonLoad(c), (types) => askNeon(c, sent(q, bound.text), bound.values, neonOptions(types, signal)));
  },
};

/** Neon's transaction(), which runs the queries as one transaction, in one request: all of them or none. A query of Neon's runs when it is awaited, so it is held in an object nothing awaits until then. */
export const neonBatch = (c: AnyClient): Batcher<"postgres"> => ({
  statement: (q, bound) => ({ query: askNeon(c, sent(q, bound.text), bound.values, neonOptions(asText)) }),
  run: (statements) => c.transaction((statements as { query: unknown }[]).map((s) => s.query)),
  rows: (q, r: any, bound) => fromTexts(q, r.rows, r.fields, c, neonLoad(c), bound),
});

const refuseReceive = () =>
  new TypeError("Reylo cannot run on this pg-promise database: its receive event rewrites every result, Reylo's rows too, so they would not have the types the query declares. Run Reylo's queries on a database initialized without receive, or on its pool (db.$pool).");

/** pg-promise's database, tasks and transactions, which send a { text, values } object to pg as it is. */
export const pgPromise: Driver<"postgres"> = {
  dialect: "postgres",
  label: "a pg-promise database, task or transaction",
  is: (c) => typeof c.manyOrNone === "function" && typeof c.result === "function",
  run: onPgPromise,
};

async function onPgPromise(db: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  if (typeof db.$config?.options?.receive === "function") throw refuseReceive();
  if (db.$config?.options?.pgNative === true) throw refuseClient();
  // Its query() resolves to the rows alone, with no columns to name.
  const ask = async (text: string, values: unknown[] | undefined, types: object) => {
    const result = await db.result({ text, values, rowMode: "array", types });
    // A task exposes no options, so a receive event there is known by the rows it rewrote: one that renames a row's keys moves a value off its place.
    if (result.rows.some((row: unknown) => !Array.isArray(row) || !result.fields.every((_: unknown, i: number) => i in row))) throw refuseReceive();
    return result;
  };
  return asking(q, bound, db, async (text) => (await ask(text, undefined, asText)).rows, (types) => ask(sent(q, bound.text), bound.values, types));
}

/** The built-in types PGlite parses itself, and every built-in array, which it parses too: the one that runs a statement is asked to keep each value's text. */
const PGLITE_TYPES = [
  16, 17, 20, 21, 23, 26, 114, 700, 701, 1082, 1114, 1184, 3802, 143, 199, 629, 651, 719, 775, 791, 1000, 1001, 1002, 1003, 1005, 1007, 1009, 1014, 1015, 1016, 1017, 1018, 1019, 1020, 1021, 1022, 1027, 1028, 1040, 1041, 1115,
  1182, 1183, 1185, 1187, 1231, 1270, 1561, 1563, 2951, 3643, 3645, 3807, 3905, 3907, 3909, 3911, 3913, 3927, 4073,
];

/** PGlite and its transactions. */
export const pglite: Driver<"postgres"> = {
  dialect: "postgres",
  label: "PGlite or its transaction",
  is: (c) => typeof c.query === "function" && typeof c.exec === "function" && (typeof c.refreshArrayTypes === "function" || typeof c.rollback === "function"),
  run: onPglite,
};

async function onPglite(db: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  // Every type the instance has a parser for, the app's own included. A transaction the app opened
  // has no table to read, so there an array of a type the database created comes as an array of its
  // elements' texts.
  const parsers = Object.fromEntries([...PGLITE_TYPES, ...Object.keys(db.parsers ?? {})].map((oid) => [oid, keepText]));
  const ask = async (text: string, values: unknown[]) => {
    const { rows, fields } = await db.query(text, values, { rowMode: "array", parsers });
    for (const row of rows) for (let i = 0; i < row.length; i++) if (row[i] !== null && typeof row[i] !== "string") row[i] = textOf(row[i]);
    return { rows: rows as Texts, fields: fields as Field[] };
  };
  // PGlite picks a parameter's serializer by the oid the server describes, which for a domain over
  // bytea has none, and sends the value's toString() (electric-sql/pglite#1244): binary data goes as
  // a view whose toString() is bytea's hex text, which leaves the parameter's type the domain's.
  const { rows, fields } = await ask(sent(q, bound.text), bound.values.map((v) => (v instanceof Uint8Array ? Object.defineProperty(v.subarray(0), "toString", { value: (...args: []) => (args.length ? Object.getPrototypeOf(v).toString.apply(v, args) : textOf(v)) }) : v)));
  return fromTexts(q, rows, fields, db, async (text) => (await ask(text, [])).rows, bound);
}

/** A client of Drizzle's own Postgres driver, by the global symbol each of its classes carries. */
export const isDrizzle = (c: AnyClient, ...classes: string[]) => classes.some((name) => (c as unknown as Record<symbol, unknown>)[Symbol.for(`@drizzle/postgres:${name}`)] === true);

/** Drizzle's Postgres driver's Pool and Connection, whose `buffer` mode hands over each value as the bytes of its text, and whose `debug` names each column's type. */
export const drizzlePostgres: Driver<"postgres"> = {
  dialect: "postgres",
  label: "Drizzle's Postgres driver's Pool or Connection",
  is(c) {
    if (isDrizzle(c, "NeonHttpClient", "HttpClient", "AuroraClient")) throw new TypeError("Reylo cannot read the results of Drizzle's HTTP clients (neon-http, http and aurora), which name no column's type. Pass Drizzle's Pool or a Connection, from neon-ws for Neon.");
    return isDrizzle(c, "Pool", "Connection");
  },
  run: onDrizzle,
};

async function onDrizzle(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  // Its cancel rejects at once, before it lands, and only on a pooled connection.
  const signal = c.isPooled !== false ? take(q, bound, true) : undefined;
  const ask = async (text: string, values: unknown[], own?: AbortSignal) => {
    const { rows, debug } = await c.query(text, values, { mode: "buffer", debug: true, ...(own ? { signal: own } : {}) });
    for (const row of rows) for (let i = 0; i < row.length; i++) row[i] &&= utf8(row[i]);
    return { rows: rows as Texts, fields: ((debug?.columns ?? []) as { name: string; oid: number }[]).map((f) => ({ name: f.name, dataTypeID: f.oid })) };
  };
  const { rows, fields } = await ask(sent(q, bound.text), bound.values, signal);
  return fromTexts(q, rows, fields, c, async (text) => (await ask(text, [])).rows, bound);
}

/** The types whose text Slonik's tag asks for: those pg's parsers or Slonik's own convert, arrays of them following. pg leaves every other type as its text. */
const SLONIK_TEXT = /* @__PURE__ */ "bool bytea int2 int4 int8 oid float4 float8 numeric money date timestamp timestamptz interval json jsonb point circle int4range int8range numrange tsrange tstzrange daterange".split(" ");
/** The types a conversion may have rounded, and their arrays: numeric, date, timestamp, timestamptz and interval. */
const SLONIK_STRICT = new Set([1700, 1231, 1082, 1182, 1114, 1115, 1184, 1185, 1186, 1187]);
type SlonikTag = { unsafe(strings: TemplateStringsArray): { typeParsers?: unknown } };
/** A template literal's strings for a tag: one empty string, frozen, with its raw form, as Slonik asks. */
const EMPTY_TEMPLATE = /* @__PURE__ */ Object.freeze(/* @__PURE__ */ Object.assign([""], { raw: /* @__PURE__ */ Object.freeze([""]) })) as unknown as TemplateStringsArray;
const slonikTags = /* @__PURE__ */ new Map<string, SlonikTag>();

/** A Slonik pool, connection or transaction, whose query() takes only its sql tag's queries. */
export const slonik: Driver<"postgres"> = {
  dialect: "postgres",
  label: "a Slonik pool, connection or transaction",
  is: (c) => typeof c.maybeOneFirst === "function" && typeof c.anyFirst === "function",
  run: onSlonik,
};

/** A statement as Slonik's tag writes one, whose values its parsers leave the server's text. */
export function slonikToken(c: AnyClient, sql: string, values: unknown[] = []): object {
  // The settings a pool names on `configuration` and its connections and transactions on `clientConfiguration` (not in Slonik's types).
  const settings = c.configuration ?? c.clientConfiguration;
  // Refused before the statement runs, since a write that committed and then reported an error invites a retry.
  if (settings?.interceptors?.some((i: AnyClient) => typeof i?.transformRow === "function" || typeof i?.transformRowAsync === "function")) {
    throw new TypeError("Reylo cannot run on this Slonik pool: one of its interceptors rewrites every row (transformRow or transformRowAsync), Reylo's too, so they would not have the types the query declares. Run Reylo's queries on a pool without that interceptor.");
  }
  // The app's own parsers are named too, so none of them applies.
  const names = [...new Set([...SLONIK_TEXT, ...(settings?.typeParsers ?? []).map((p: { name: string }) => p.name)])];
  let tag = slonikTags.get(names.join());
  if (!tag) slonikTags.set(names.join(), (tag = appPackage<{ createSqlTag(options: object): SlonikTag }>("slonik", "Reylo runs a query on Slonik with a sql tag from the app's own slonik package").createSqlTag({ typeParsers: names.map((name) => ({ name, parse: keepText })) })));
  const token = tag.unsafe(EMPTY_TEMPLATE);
  if (token.typeParsers === undefined) throw new TypeError("Reylo cannot run on this Slonik: its sql tag takes no type parsers per query (createSqlTag's typeParsers option), so its pool's parsers would turn numeric, timestamp and interval values into lossy numbers. Upgrade slonik to 49.12.0 or later.");
  return Object.freeze({ ...token, sql, values });
}

async function onSlonik(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  const ask = async (sql: string, values: unknown[]) => {
    const { rows, fields } = (await c.query(slonikToken(c, sql, values))) as { rows: Record<string, unknown>[]; fields: { name: string; dataTypeId: number }[] };
    // pg parses an array's text into an array of its elements' texts, which is written back as the server had it.
    const text = (oid: number): Read => (v, name) => {
      const rounded = (e: unknown): boolean => (Array.isArray(e) ? e.some(rounded) : e !== null && e !== undefined && typeof e !== "string");
      if (SLONIK_STRICT.has(oid) && rounded(v)) throw new DecodeError(`Column "${name}" reached Reylo already converted by Slonik's driver (${v instanceof Date ? "a Date" : typeof v}), which ignored the query's type parsers, as a custom driverFactory may: Reylo refuses it rather than return a value that may have been rounded.`);
      return typeof v === "string" ? v : textOf(v);
    };
    return { rows: rows.map((row) => fields.map((f) => row[f.name])), fields: fields.map((f) => ({ name: f.name, dataTypeID: f.dataTypeId, text: text(f.dataTypeId) })) };
  };
  const { rows, fields } = await ask(sent(q, bound.text), bound.values.map((v) => (v instanceof Uint8Array ? textOf(v) : v)));
  return fromTexts(q, rows, fields, c, async (text) => allTexts(await ask(text, [])), bound);
}

/** Effect SQL's Postgres client, as effect(query, params) from reylo/effect passes it (src/effect.ts): it binds and hands over every value as its text. */
export const effectPostgres: Driver<"postgres"> = {
  dialect: "postgres",
  label: "the client effect(query, params) from reylo/effect passes",
  is: (c) => EFFECT_SQL in c,
  async run(c, q, bound) {
    const effect = (c as unknown as EffectSql)[EFFECT_SQL] as Extract<EffectSql[typeof EFFECT_SQL], { dialect: "postgres" }>;
    const { values, fields } = await effect.text(sent(q, bound.text), bound.values.map(textOf));
    return fromTexts(q, values.map((row) => [...row]), fields.map((f) => ({ name: f.name, dataTypeID: f.dataTypeId })), effect.key, async (text) => (await effect.text(text, [])).values as Texts, bound);
  },
};

/**
 * Bun.sql's client, transactions, savepoints and reserved connections, which have
 * commitDistributed(). From Bun 1.4.4 `.raw()` hands over each value's bytes, text or for some
 * types binary; before, Bun converts the values itself, and each is written back as the server's text.
 */
export const bunPostgres: Driver<"postgres"> = {
  dialect: "postgres",
  label: "a Bun.sql client",
  is: (c) => typeof c.unsafe === "function" && typeof c.commitDistributed === "function",
  run: onBun,
};

/** `json`, `jsonb` and their arrays. */
const DOCUMENTS = /* @__PURE__ */ new Set([114, 3802, 199, 3807]);
/** The date and time types, by their arrays' oids. */
const TIME_ARRAYS: Readonly<Record<number, number>> = { 1182: 1082, 1115: 1114, 1185: 1184 };
/** A value Bun converted, as the text the server wrote for it: a Date as the wall clock or the instant it stands for, and an array by its elements. A document, or an array of them, stays as Bun parsed it. */
function bunText(v: unknown, oid = 0, name = ""): unknown {
  if (v === null || v === undefined || DOCUMENTS.has(oid)) return v ?? null;
  if (Array.isArray(v) && TIME_ARRAYS[oid]) return textOf(v.map((e) => bunText(e, TIME_ARRAYS[oid], name)));
  if (typeof v === "string") return v;
  if (v instanceof Date) {
    if (Number.isNaN(v.getTime())) throw new DecodeError(`Column "${name}": the driver returned an Invalid Date, which is how Bun.sql decodes a date or timestamp it cannot read into a JavaScript Date (one after 13 September 275760, and before Bun 1.4.4 one before 1 AD). Reylo refuses it rather than return a wrong value.`);
    const text = v.toISOString().replace("T", " ").replace("Z", "");
    return postgresYear(oid === 1082 ? text.split(" ")[0]! : oid === 1114 ? text : `${text}+00`);
  }
  if ((v === Infinity || v === -Infinity) && (oid === 1082 || oid === 1114 || oid === 1184)) return v > 0 ? "infinity" : "-infinity";
  return textOf(floats(ArrayBuffer.isView(v) && !(v instanceof Uint8Array) ? Array.from(v as unknown as ArrayLike<number>) : v));
}
const floats = (v: unknown): unknown => (typeof v === "number" ? floatText(v) : Array.isArray(v) ? v.map(floats) : v);

async function onBun(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  const { prepare } = c.options ?? {};
  const rawJson = (JSON as { rawJSON?: (text: string) => unknown }).rawJSON;
  // Bun serializes a value for a JSON parameter itself, so JSON text would be stored as a JSON
  // string: a client that prepares gets the text read back, each number and string as its own text.
  // One that doesn't learns no parameter's type, and gets the text.
  const values = bound.values.map((v, i) => {
    if (typeof v !== "string" || prepare === false || !bound.json?.includes(i)) return v;
    const value: unknown = JSON.parse(v, (_key, x: unknown, context?: { source?: string }) => (rawJson && (typeof x === "number" || typeof x === "string") && context?.source !== undefined ? rawJson(context.source) : x));
    return { toJSON: () => value };
  });
  const reads = typeof prepare === "boolean" && describesColumns();
  const text = sent(q, bound.text);
  const pending = c.unsafe(text, values);
  if (!reads || typeof pending?.raw !== "function") {
    const rows: Record<string, unknown>[] = await going(pending);
    if (!rows.length) return [];
    const mine = columnNames(q), names = Object.keys(rows[0]!);
    // A query defined by hand without its columns gets each value as Bun gave it, since nothing names its type.
    if (!q.row) return rows.map((row) => rowBy(q, names)(names.map((n) => row[n])));
    return fromTexts(q, rows.map((row) => names.map((n) => row[n])), names.map((name) => ({ name, dataTypeID: 0, text: (v) => bunText(v, q.oids?.[mine.length > 1 ? mine.lastIndexOf(name) : 0], name) })), c, async () => [], bound, false, true);
  }
  const ask = async (query: AnyClient, binary: boolean) => {
    // A query without parameters runs as a simple query, whose results are text on every run.
    if (!binary) query.simple?.();
    const raw: (Uint8Array | null)[][] & { columns?: { name: string; type: number }[] } = await going(query.raw());
    if (!Array.isArray(raw.columns)) throw new TypeError("Reylo cannot read this Bun.sql client's rows: its .raw() result describes no columns, which Bun 1.4.4 and later do.");
    return { rows: raw as unknown[][], fields: raw.columns.map((f): Field => ({ name: f.name, dataTypeID: f.type, text: (v, name) => (binary && BUN_BINARY.has(f.type) ? binaryText(f.type, v, name) : utf8(v)) })) };
  };
  const { rows, fields } = await ask(pending, prepare && values.length > 0);
  return fromTexts(q, rows, fields, c, async (sql) => allTexts(await ask(c.unsafe(sql), false)), bound);
}
