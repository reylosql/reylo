// Postgres's drivers on a statement the build resolved (src/statement.ts). Each hands over every
// value as the server's text, whatever parsers the app set up, and the statement's own readers turn
// it into the column's value. A driver never mutates the app's client or changes its other queries.
import { checkedOut, whileRunning, type AbortSignal, type AnyClient } from "./execute.ts";
import type { Load } from "./postgres-live.ts";
import { textOf } from "./postgres-values.ts";
import { columnNames, rowsOf, sent, take, type Bound, type Driver, type Statement } from "./statement.ts";
import { utf8 } from "./values.ts";

type Q = Statement<"postgres">;
type Texts = (string | null)[][];
type Field = { readonly name: string; readonly dataTypeID: number };

const keepText = (x: string) => x;
/** A decoder table that keeps every value its text, whatever the app registered. */
export const asText = { getTypeParser: () => keepText };

const refuseClient = () =>
  new TypeError("Reylo cannot read this pg client's results: it is pg's native client, or one set up with binary: true, or a wrapper that converts each value itself, and Reylo reads every value from the server's text. Pass pg's own JavaScript Client or Pool, with binary off.");

/** A result's rows from each value's text: read as the statement's columns are, or as the live database says where the build can't. */
export async function fromTexts(q: Q, rows: Texts, fields: readonly Field[], key: object, load: Load): Promise<unknown[]> {
  if (!rows.length) return [];
  const live = await q.live?.(key, fields.map((f) => ({ name: f.name, oid: f.dataTypeID })), load);
  return rowsOf(q, rows, fields.map((f) => f.name), false, undefined, live);
}

/** Runs a statement whose client asks its types for each column's parser, as pg's family does: one that never asks converts values itself, and is refused. */
async function asking(q: Q, key: object, load: Load, run: (types: object) => Promise<{ rows: Texts; fields?: Field[] }>): Promise<unknown[]> {
  let asked = false;
  const { rows, fields = [] } = await run({
    getTypeParser(_oid: number, format?: string) {
      asked = true;
      if (format !== undefined && format !== "text") throw refuseClient();
      return keepText;
    },
  });
  if (fields.length && !asked) throw refuseClient();
  return fromTexts(q, rows, fields, key, load);
}

/** pg's own Pool, whose clients Reylo checks out itself: not Neon's or @vercel/postgres's, whose clients go over a WebSocket (`neonConfig`), nor one a wrapper replaced query() or connect() on, nor one in pipeline mode, where a cancel may stop another statement. */
function ownPool(c: AnyClient): boolean {
  const base = (key: string) => {
    let found: AnyClient | undefined;
    for (let p = Object.getPrototypeOf(c); p && p !== Object.prototype; p = Object.getPrototypeOf(p)) if (Object.hasOwn(p, key)) found = p;
    return found?.[key];
  };
  const proto = c.Client?.prototype;
  return typeof c.idleCount === "number" && typeof proto?.getTypeParser === "function" && !("neonConfig" in proto) && !c.options?.pipeline && c.query === base("query") && c.connect === base("connect");
}

/** Resolves once `client` has run every statement queued on it, and rejects if its connection ends first. */
const idle = (client: AnyClient): Promise<void> =>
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
const giveBack = (client: AnyClient) => void idle(client).then(() => client.release(), () => client.release(true));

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
    return await whileRunning(running, signal, () => {
      // As pg's Client#cancel does, on a connection made as the pool makes its clients', which needs no free slot or sign-in.
      cancel = new pool.Client(pool.options).connection as AnyClient;
      cancel.on("error", () => {}).on("connect", () => cancel!.cancel(client.processID, client.secretKey));
      if (typeof client.host === "string" && client.host.startsWith("/")) cancel.connect(`${client.host}/.s.PGSQL.${client.port}`);
      else cancel.connect(client.port, client.host);
    });
  } finally {
    cancel?.stream?.destroy?.();
    client.off("error", fail).off("end", fail);
    failed || cancel ? client.release(true) : giveBack(client);
  }
}

/** pg's Client, PoolClient and Pool, and Neon's and @vercel/postgres's, which are pg's shape. */
export const pg: Driver<"postgres"> = {
  label: "pg's Pool or Client, Neon's or @vercel/postgres's",
  run(c, q, bound) {
    const client = typeof c.getTypeParser === "function";
    if (typeof c.query !== "function" || !(client || (typeof c.connect === "function" && typeof c.Client === "function"))) return undefined;
    return onPg(c, client, q, bound);
  },
};

async function onPg(c: AnyClient, client: boolean, q: Q, bound: Bound): Promise<unknown[]> {
  // Refused before anything is sent: a write would have committed before its rows could not be read.
  if ((client ? c.binary || (c.native && typeof c.native === "object") : c.options?.binary || c.Client.prototype?._hasActiveQuery)) throw refuseClient();
  const query = (types: object) => ({ text: sent(q, bound.text), values: bound.values, rowMode: "array", types });
  const load: Load = async (text) => (await c.query({ text, rowMode: "array", types: asText })).rows;
  const signal = bound.signal && ownPool(c) ? take(q, bound, false) : undefined;
  return asking(q, c, load, (types) => (signal ? onOwnClient(c, signal, (own) => own.query(query(types))) : c.query(query(types))));
}

/**
 * postgres.js, whose clients, transactions, savepoints and reserved connections have typed(). It
 * types a value by its JavaScript type or by what the server described, and a date by `new Date()`,
 * so every parameter goes as the text Postgres reads, declared `unknown` (705), which the server
 * reads as the parameter's type. From 4.2 a query takes parsers of its own and leaves the app's
 * `transform` out; before, `.raw()` hands over each value's bytes.
 */
export const postgresJs: Driver<"postgres"> = {
  label: "a postgres.js client",
  run: (c, q, bound) => (typeof c.unsafe === "function" && typeof c.typed === "function" && typeof c.commitDistributed !== "function" ? onPostgresJs(c, q, bound) : undefined),
};

type JsRows = Texts & { columns?: { name: string; type: number }[] | null };
const ownParsers = (pending: AnyClient) => typeof pending.parsers === "function" && typeof pending.transform === "function" && typeof pending.values === "function";

async function onPostgresJs(c: AnyClient, q: Q, bound: Bound): Promise<unknown[]> {
  // Prepared, as postgres.js prepares its own queries: its unsafe() prepares nothing by default. A client made with `prepare: false` still prepares nothing.
  const text = sent(q, bound.text);
  const start = (on: AnyClient): AnyClient => on.unsafe(text, bound.values.map((v) => c.typed(textOf(v), 705)), { prepare: true });
  const pending = start(c);
  if (typeof pending?.raw !== "function") throw new TypeError("Reylo cannot read this client's results: its unsafe() returns no postgres.js query, whose raw() hands over the server's text.");
  // 4.2 cancels on its signal(). On a pool the statement runs on a connection reserved for it alone, since a cancel stops whatever the connection runs when it lands.
  const signal = typeof pending.signal === "function" && ownParsers(pending) ? take(q, bound, false) : undefined;
  if (!signal) return await jsRows(c, c, q, pending);
  if (typeof c.reserve !== "function") return await jsRows(c, c, q, pending.signal(signal));
  const reserved = await c.reserve().signal(signal);
  try {
    return await jsRows(c, reserved, q, start(reserved).signal(signal));
  } finally {
    await reserved.release();
  }
}

async function jsRows(c: AnyClient, on: AnyClient, q: Q, pending: AnyClient): Promise<unknown[]> {
  const texts = async (query: AnyClient): Promise<JsRows> => {
    if (ownParsers(query)) return await query.values().parsers(() => keepText).transform(false);
    const raw = await query.raw();
    for (const row of raw) {
      // A row transform runs on `.raw()` rows too, and leaves them no array of each value's bytes.
      if (!Array.isArray(row)) throw new TypeError("Reylo cannot read this postgres.js client's rows: its transform.row rewrites every row. Run Reylo's queries on a postgres() instance without transform.row, or on postgres.js 4.2 or later.");
      for (let i = 0; i < row.length; i++) row[i] &&= utf8(row[i]);
    }
    return raw;
  };
  const rows = await texts(pending);
  // Before 4.2 a `transform.column` renames the result's columns, and the statement's names are found under it.
  const rename = ownParsers(pending) ? undefined : c.options?.transform?.column?.from;
  const names = rename && new Map(columnNames(q).map((n) => [rename(n), n!]));
  return fromTexts(q, rows, (rows.columns ?? []).map((f) => ({ name: names?.get(f.name) ?? f.name, dataTypeID: f.type })), c, async (sql) => await texts(on.unsafe(sql)));
}
