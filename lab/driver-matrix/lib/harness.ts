// The scenario runner every driver job shares. A job describes one driver version against one
// server: the client shapes it offers (pool, connection, checked-out connection, transaction,
// savepoint, reserved connection, ...) and a raw row count that reads through the driver
// itself, never through reylo. A job names the adapter its package goes to (`reylo/adapters/pg`), and a shape
// another one where it needs it (Neon's neon() function, reylo/adapters/neon). Each scenario runs a statement
// through that adapter, `reylo(client).run(query, params)`, and asserts the result; a record per
// scenario is appended to the JSON Lines file named by DM_OUT.
//
// Everything here is erasable TypeScript, so Node runs it with its built-in type stripping and
// Bun runs it as is. The runtime under test is imported by relative path.
import { appendFileSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import type { EngineType } from "../../../src/engine-type.ts";
import { defineQuery, TransactionError } from "../../../src/index.ts";
import { jsonNumbers } from "../../../src/render.ts";
import { columnKind } from "../../../src/values.ts";
import { handWritten } from "./hand-written.ts";

export type Dialect = "postgres" | "mysql" | "sqlite";
/** How every method of this client's adapter must answer: the value itself, throwing at once (better-sqlite3, node:sqlite, bun:sqlite, SQLite Wasm, sql.js), or a promise, never throwing at once. */
export type Kind = "sync" | "async";
export type Client = any;
export type Body = (client: Client) => Promise<unknown>;

/** The four transaction scenarios, written against the shape's own transaction API. */
export type TxOps = {
  /** Runs body in a transaction that commits. */
  commit(body: Body): Promise<unknown>;
  /** Runs body in a transaction that is then rolled back (a thrown error or an explicit rollback). */
  rollback(body: Body): Promise<unknown>;
  /** Runs outer, then inner inside a savepoint that is rolled back, then commits. */
  savepoint?(outer: Body, inner: Body): Promise<unknown>;
  /** Begins a transaction, runs body and rolls back, each handed to the driver with none awaited before the next. */
  queued?(body: Body): Promise<unknown>;
  /** Runs body, which rejects with a driver error, the way a user writes it: the transaction must roll back and the error reach the caller. */
  failing(body: Body): Promise<unknown>;
};

export type Shape = {
  name: string;
  kind: Kind;
  /** The adapter this shape goes to, by subpath, where it is another than the job's. */
  adapter?: string;
  /** Runs fn with a fresh client object of this shape, and cleans up after it. Omitted for a shape that only has transaction scenarios. */
  scope?: (fn: (client: Client) => Promise<void>) => Promise<void>;
  tx?: TxOps;
  /** better-sqlite3 and bun:sqlite: the database whose synchronous db.transaction(fn) is under test. */
  syncTx?: Client;
  /** Scenarios that do not apply to this shape, with the reason. */
  skip?: Partial<Record<string, string>>;
  /** "shape only": the client is real but its transport is stubbed. */
  live?: boolean;
  /** The scope runs inside an open transaction, so a write is not visible to the raw count until it ends. */
  inTransaction?: boolean;
  /** reylo does not support this client: reylo(client), or else each statement, must be refused with its own TypeError matching this. Only S9 runs. */
  refused?: RegExp;
  /** The statements without their `inputs`, as a query defined by hand or built before 2026-10-12 has them (a failing control). */
  untyped?: boolean;
  /** The adapter has a batch(), which runs the driver's own (S13); on any other, reylo(client) must have none. "refused": the adapter has one and this version of the driver does not, so batch() must be refused. */
  batch?: boolean | "refused";
  /** The adapter has no transaction(), since the driver has none that takes a function (D1, Neon's neon()): reylo(client) must have none, with this reason. */
  noTransaction?: string;
  /** Puts the client right after a scenario that failed, so that the next one starts as on a new client. */
  reset?: () => Promise<unknown>;
  /** The scope hands out a pool of one connection, for db.stream(): only the S15 scenarios run. */
  stream?: boolean;
};

export type Job = {
  pkg: string;
  version: string;
  target: string;
  dialect: Dialect;
  /** The adapter the package goes to, by subpath: `pg` for `reylo/adapters/pg`. */
  adapter: string;
  shapes: Shape[];
  /** Rows in the scratch table with this tag, read through the driver without reylo. */
  count(tag: string): Promise<number>;
  close?(): Promise<unknown>;
  /** Scenarios that do not apply to the whole job, with the reason. */
  skip?: Partial<Record<string, string>>;
};

/** "documented": a call the app did not await outlived its own rollback, where the docs say to await every call and the driver alone does the same. "unsupported": reylo refused the client or the statement with its own TypeError, as its contract says for this shape. */
export type Status = "pass" | "fail" | "skip" | "not run" | "unsupported" | "documented";
export type Result = {
  pkg: string;
  version: string;
  runtime: string;
  target: string;
  shape: string;
  /** The adapter the shape ran through, by subpath. */
  adapter?: string;
  scenario: string;
  status: Status;
  live: boolean;
  error?: string;
  detail?: string;
};

export const runtime = typeof (globalThis as any).Bun !== "undefined" ? `bun ${(globalThis as any).Bun.version}` : `node ${process.versions.node}`;
export const here = fileURLToPath(new URL("..", import.meta.url));
export const requireFrom = createRequire(new URL("../package.json", import.meta.url));

/** --pkg <alias> --version <version> [--target <label>] [--from <dir>] [key value ...] */
export function args(): Record<string, string> {
  const out: Record<string, string> = {};
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i += 2) out[argv[i]!.replace(/^--/, "")] = argv[i + 1]!;
  return out;
}

export function seedSql(dialect: "postgres" | "mysql" | "sqlite"): string {
  return readFileSync(new URL(`../seed/${dialect}.sql`, import.meta.url), "utf8");
}

/** Splits a seed file into statements (no statement in them contains a semicolon). */
export function statements(sql: string): string[] {
  return sql
    .split("\n")
    .filter((line) => !line.startsWith("--"))
    .join("\n")
    .split(";")
    .map((s) => s.trim())
    .filter(Boolean);
}

const out = process.env.DM_OUT;
export function emit(result: Result): void {
  const line = JSON.stringify(result);
  if (out) appendFileSync(out, line + "\n");
  const mark = result.status === "pass" ? "ok  " : result.status === "fail" ? "FAIL" : result.status === "skip" ? "skip" : result.status === "documented" ? "docs" : result.status === "unsupported" ? "unsp" : "----";
  console.log(`${mark} ${result.pkg}@${result.version} [${result.target}] ${result.shape} :: ${result.scenario}${result.error ? ` -- ${result.error}` : ""}`);
}

// ---------------------------------------------------------------------------------------------
// Assertions and error description

/** A breach of reylo's contract seen by the harness (for example run() throwing synchronously on an asynchronous client). */
export class Violation extends Error {}

class Mismatch extends Error {}
/** Rows a call left in the table after the app's own rollback; `rule` is the documented one the call broke, if any. */
class LeftBehind extends Mismatch {
  readonly rule: string | undefined;
  constructor(message: string, rule?: string) {
    super(message);
    this.rule = rule;
  }
}

export function describe(e: unknown): string {
  if (e instanceof Error) {
    const fields = codeFields(e);
    const tags = Object.entries(fields)
      .filter(([k]) => k !== "message")
      .map(([k, v]) => `${k}=${String(v)}`)
      .join(" ");
    return `${e.constructor?.name ?? "Error"}: ${oneLine(e.message)}${tags ? ` [${tags}]` : ""}`;
  }
  try {
    return `non-Error thrown: ${oneLine(JSON.stringify(e))}`;
  } catch {
    return `non-Error thrown: ${String(e)}`;
  }
}

export function oneLine(s: string, max = 300): string {
  const t = String(s).replace(/\s+/g, " ").trim();
  return t.length > max ? t.slice(0, max) + "..." : t;
}

function codeFields(e: any): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const key of ["code", "errno", "sqlState", "sqlstate", "errcode", "errstr", "rawCode", "extendedCode", "severity"]) {
    if (e?.[key] !== undefined && e?.[key] !== null && e?.[key] !== "") out[key] = e[key];
  }
  if (e?.cause && typeof e.cause === "object") {
    for (const key of ["code", "errno", "sqlState"]) if (e.cause[key] !== undefined) out[`cause.${key}`] = e.cause[key];
  }
  if (e?.body && typeof e.body === "object" && e.body.code !== undefined) out["body.code"] = e.body.code;
  return out;
}

function eq(actual: unknown, expected: unknown, what: string): void {
  const a = JSON.stringify(normalize(actual));
  const b = JSON.stringify(normalize(expected));
  if (a !== b) throw new Mismatch(`${what}: expected ${b}, got ${oneLine(safeJson(actual), 400)}`);
}

function safeJson(v: unknown): string {
  try {
    return JSON.stringify(v, (_k, x) => (typeof x === "bigint" ? `${x}n` : x)) ?? String(v);
  } catch {
    return String(v);
  }
}

// Every scenario but S10 tests the dispatch, not the decoding: a BIGINT count, a TINYINT(1) boolean
// or a numeric string compares equal to the plain value, so a row fails only when it carries the
// wrong data. S10 compares each value with its JavaScript type (typedEq).
function normalize(v: unknown): unknown {
  if (typeof v === "bigint") return Number(v);
  if (typeof v === "boolean") return v ? 1 : 0;
  if (typeof v === "string" && /^-?\d+$/.test(v)) return Number(v);
  if (Array.isArray(v)) return v.map(normalize);
  if (v && typeof v === "object") return Object.fromEntries(Object.keys(v).sort().map((k) => [k, normalize((v as any)[k])]));
  return v;
}

type ErrorExpectation = { codes: (string | number | RegExp)[]; message: RegExp };
const expected: Record<Dialect, { syntax: ErrorExpectation; dup: ErrorExpectation }> = {
  postgres: {
    syntax: { codes: ["42601"], message: /syntax error/i },
    dup: { codes: ["23505"], message: /duplicate key/i },
  },
  mysql: {
    syntax: { codes: ["ER_PARSE_ERROR", 1064, "1064"], message: /errno 1064|SQL syntax/i },
    dup: { codes: ["ER_DUP_ENTRY", 1062, "1062"], message: /errno 1062|Duplicate entry/i },
  },
  sqlite: {
    // Turso's engine 0.4 words its syntax error "unexpected token 'selec' at offset 0".
    syntax: { codes: [/^(ERR_)?SQLITE_ERROR$/, 1], message: /syntax error|unexpected token/i },
    dup: { codes: [/SQLITE_CONSTRAINT/, 19, 1555, 2067], message: /UNIQUE constraint failed|SQLITE_CONSTRAINT/i },
  },
};

/** The rejection must be the driver's own error with its code, not reylo's TypeError or a harness violation. */
function expectDriverError(e: unknown, dialect: Dialect, which: "syntax" | "dup"): string {
  if (e instanceof Violation) throw e;
  if (e instanceof Mismatch) throw e;
  if (e instanceof TypeError && /reylo/.test(e.message)) throw new Mismatch(`reylo's TypeError instead of the driver's error: ${describe(e)}`);
  if (!(e instanceof Error)) throw new Mismatch(`rejected with a non-Error: ${describe(e)}`);
  const want = expected[dialect][which];
  const fields = codeFields(e);
  const values = Object.values(fields);
  const byCode = values.some((v) => want.codes.some((c) => (c instanceof RegExp ? c.test(String(v)) : c === v)));
  if (byCode) return describe(e);
  if (want.message.test(e.message)) return `${describe(e)} (matched by message: the error carries no code field)`;
  throw new Mismatch(`not the driver's ${which === "dup" ? "unique-violation" : "syntax"} error: ${describe(e)}`);
}

/** The fields `.try()`'s error must carry on each dialect, whichever driver ran the statement; a list holds the values a driver may give. */
function queryErrorFields(job: Job, which: "syntax" | "dup"): Record<string, unknown> {
  if (job.dialect === "postgres") {
    return which === "dup"
      ? { code: "23505", schema: "driver_matrix", table: "uniq", constraint: "uniq_pkey", detail: "Key (k)=(taken) already exists." }
      : { code: "42601", position: 1 };
  }
  if (job.dialect === "mysql") return which === "dup" ? { errno: 1062, sqlState: "23000", key: "uniq.PRIMARY" } : { errno: 1064, sqlState: "42000" };
  // sqlite3 and the sqlite package give only the primary code, and Turso's engine none, or the
  // primary one's number before 0.8.
  const turso = /tursodatabase/.test(job.pkg);
  const primaryOnly = job.pkg === "sqlite3" || job.pkg === "sqlite" || (turso && /^0\.[0-7]\./.test(job.version));
  if (which === "syntax") return turso ? { code: undefined, errcode: undefined } : { code: "SQLITE_ERROR", errcode: 1 };
  if (turso && !primaryOnly) return { code: undefined, errcode: undefined, message: "UNIQUE constraint failed: uniq.k", table: undefined, columns: undefined };
  return primaryOnly ? { code: "SQLITE_CONSTRAINT", errcode: 19, table: "uniq", columns: ["k"] } : { code: "SQLITE_CONSTRAINT_PRIMARYKEY", errcode: 1555, table: "uniq", columns: ["k"] };
}

/** `.try()`'s result must be `{ error }`, Reylo's reading of the database's error, whose cause is the driver's own. */
function expectQueryError(r: any, job: Job, which: "syntax" | "dup"): string {
  if (!r || typeof r !== "object" || r.value !== undefined || !r.error) throw new Mismatch(`expected { error }, got ${oneLine(safeJson(plainResult(r)))}`);
  const e = r.error;
  if (!(e instanceof Error) || e.name !== "QueryError") throw new Mismatch(`the error is not Reylo's QueryError: ${describe(e)}`);
  if (!(e.cause instanceof Error)) throw new Mismatch(`the error's cause is not the driver's error: ${describe(e.cause)}`);
  const want = queryErrorFields(job, which);
  const got = Object.fromEntries(Object.keys(want).map((k) => [k, k === "message" ? e.message : e[k]]));
  if (safeJson(got) !== safeJson(want)) throw new Mismatch(`read ${oneLine(safeJson(got))}, expected ${oneLine(safeJson(want))}`);
  return `QueryError ${Object.entries(got).filter(([k]) => k !== "message").map(([k, v]) => `${k}=${Array.isArray(v) ? v.join(",") : String(v)}`).join(" ")}: ${oneLine(e.message, 120)}`;
}

// ---------------------------------------------------------------------------------------------
// Calling reylo, with its return discipline checked on every call

type Ctx = { job: Job; shape: Shape; kind: Kind; /** The shape's adapter. */ reylo: (client: Client) => any; /** reylo(client), made once for each client, as an app makes it. */ db(client: Client): any };

const adapters = new Map<string, (client: Client) => any>();
/** The reylo() of a subpath, imported once. */
async function adapter(subpath: string): Promise<(client: Client) => any> {
  let reylo = adapters.get(subpath);
  if (!reylo) adapters.set(subpath, (reylo = (await import(`../../../src/adapters/${subpath}.ts`)).reylo as (client: Client) => any));
  return reylo;
}

async function context(job: Job, shape: Shape): Promise<Ctx> {
  const reylo = await adapter(shape.adapter ?? job.adapter);
  const made = new WeakMap<object, any>();
  const db = (client: Client) => {
    let own = made.get(client);
    if (!own) made.set(client, (own = reylo(client)));
    return own;
  };
  return { job, shape, kind: shape.kind, reylo, db };
}

function isThenable(v: unknown): v is PromiseLike<unknown> {
  return v != null && (typeof v === "object" || typeof v === "function") && typeof (v as any).then === "function";
}

/** What a method of an adapter answered, held to its kind: a value or a throw on a client that answers at once, and a promise on every other, which never throws at once. */
function answered(ctx: Ctx, method: string, f: () => unknown): any {
  let r: unknown;
  try {
    r = f();
  } catch (e) {
    if (ctx.kind === "sync") throw e;
    throw new Violation(`${method} threw synchronously: ${describe(e)}`);
  }
  if (ctx.kind === "sync" && isThenable(r)) {
    r.then(() => {}, () => {});
    throw new Violation(`${method} returned a promise on a client that answers at once`);
  }
  if (ctx.kind === "async" && !isThenable(r)) throw new Violation(`${method} returned ${r === null ? "null" : typeof r} instead of a promise`);
  return r;
}

/** db.run(q, params) on reylo(client). It is called before this function's first await, so a caller that queues statements by hand (sqlite3's serialize()) keeps their order. */
export async function call(ctx: Ctx, q: any, client: Client, params?: Record<string, unknown>): Promise<any> {
  const db = ctx.db(client);
  return await answered(ctx, "run()", () => (params === undefined ? db.run(q) : db.run(q, params)));
}

/** A `try()` result as plain data: the value, or the error's message and fields without its cause. */
function plainResult(r: any): unknown {
  if (!r || typeof r !== "object" || !r.error) return r;
  const { cause: _cause, ...fields } = r.error;
  return { error: { message: r.error.message, ...fields } };
}

/** db.try(q, params), held to its adapter's kind as run() is. */
export async function callTry(ctx: Ctx, q: any, client: Client, params?: Record<string, unknown>): Promise<any> {
  const db = ctx.db(client);
  return await answered(ctx, "try()", () => (params === undefined ? db.try(q) : db.try(q, params)));
}

/**
 * A transaction's callback written once for both kinds, as a generator that yields each call's
 * answer: on a client that answers at once it runs through with no promise, and on any other each
 * answer is awaited, and its rejection thrown where the call was made.
 */
type Steps = (tx: Tx) => Generator<unknown, unknown, any>;
/** The transaction's methods, each held to its adapter's kind. */
type Tx = { run(q: any, params?: object): unknown; try(q: any, params?: object): unknown; transaction(f: Steps): unknown };
function stepped(ctx: Ctx, f: Steps): (tx: any) => unknown {
  const steps = (tx: any) =>
    f({
      run: (q, params) => answered(ctx, "tx.run()", () => tx.run(q, params)),
      try: (q, params) => answered(ctx, "tx.try()", () => tx.try(q, params)),
      transaction: (inner) => answered(ctx, "tx.transaction()", () => tx.transaction(stepped(ctx, inner))),
    });
  if (ctx.kind === "sync")
    return (tx) => {
      const g = steps(tx);
      let s = g.next();
      while (!s.done) s = g.next(s.value);
      return s.value;
    };
  return async (tx) => {
    const g = steps(tx);
    let s = g.next();
    while (!s.done) {
      let v: unknown;
      try {
        v = await s.value;
      } catch (e) {
        s = g.throw(e);
        continue;
      }
      s = g.next(v);
    }
    return s.value;
  };
}
/** db.transaction() on reylo(client), its result held to the adapter's kind. */
async function transact(ctx: Ctx, client: Client, f: Steps): Promise<any> {
  const db = ctx.db(client);
  return await answered(ctx, "transaction()", () => db.transaction(stepped(ctx, f)));
}
/** What a call threw or rejected with. */
async function thrownBy(f: () => Promise<unknown>, what: string): Promise<unknown> {
  try {
    await f();
  } catch (e) {
    if (e instanceof Violation || e instanceof Mismatch) throw e;
    return e;
  }
  throw new Mismatch(`${what} did not fail`);
}

// ---------------------------------------------------------------------------------------------
// The statements, per dialect

// Parameter types as the engine writes them (spec/index.ts), each with what the run time reads of it.
const T = {
  int4: { kind: "integer", bits: 32, label: "int4" },
  int8: { kind: "integer", bits: 64, label: "int8" },
  bool: { kind: "boolean", label: "bool" },
  text: { kind: "string", label: "text" },
  bytea: { kind: "bytes", label: "bytea" },
  date: { kind: "date", label: "date" },
  timestamp: { kind: "datetime", tick: "1/1000000", label: "timestamp" },
  timestamptz: { kind: "instant", tick: "1/1000000", label: "timestamptz" },
  json: { kind: "json" },
  float8: { kind: "float", exponent_bits: 11, mantissa_bits: 52, infinity: true, nan: true, label: "float8" },
};
const array = (element: object, name?: string) => ({ kind: "array", element: { type: element }, ...(name === undefined ? {} : { label: name }) });

export function queries(d: Dialect, typed = true) {
  const t = (n: string) => (d === "sqlite" ? n : `driver_matrix.${n}`);
  const cast = (p: string, ty: string) => (d === "postgres" ? `${p}::${ty}` : p);
  // Each statement compiled by the engine's lexer, as a build step compiles it (./hand-written.ts).
  const q = (sql: string, params: string[], cardinality: "many" | "one" | "maybeOne" | "none" = "many", extra: Record<string, unknown> = {}) =>
    defineQuery<any, any, any, any>({ dialect: d, ...handWritten(sql, d, params), cardinality, ...extra, ...(typed ? {} : { inputs: undefined }) });
  const repeatedSql = `select id, name from ${t("people")} where id = :id and name = (select name from ${t("people")} where id = :id)`;
  const starred = d === "sqlite" ? "select * from people where id = 1" : `table ${t("people")} order by id limit 1`;
  const repeatedText =
    d === "postgres"
      ? `select id, name from ${t("people")} where id = $1 and name = (select name from ${t("people")} where id = $1)`
      : `select id, name from ${t("people")} where id = ? and name = (select name from ${t("people")} where id = ?)`;
  return {
    params: q(`select id, name, active, score from ${t("people")} where id = :i and name = :t and active = :b and ${cast(":nul", "int")} is null`, ["i", "t", "b", "nul"], "one"),
    omitted: q(`select id from ${t("people")} where id = :i and ${cast(":omit", "text")} is null`, ["i", "omit"], "many"),
    // `inputs` as the loader writes it from the analysis (src/loader.ts); without it reylo converts no array.
    list: q(`select id from ${t("people")} where id = any(:ids) and name = any(:names) order by id`, ["ids", "names"], "many", { inputs: { ids: { type: array(T.int4) }, names: { type: array(T.text) } } }),
    typedArrays: q(`select :b::bool[]::text as b, extract(epoch from (:d::timestamptz[])[1])::text as d, array(select encode(x, 'hex') from unnest(:x::bytea[]) as x)::text as x`, ["b", "d", "x"], "one", { inputs: { b: { type: array(T.bool) }, d: { type: array(T.timestamptz) }, x: { type: array(T.bytea) } } }),
    jsonArrays: q(`select (:a::jsonb)::text as a, (:e::jsonb)::text as e`, ["a", "e"], "one", { inputs: { a: { type: T.json }, e: { type: T.json } } }),
    // Postgres and MySQL type a parameter read as JSON as JSON (`::jsonb`, json_extract's document), and the text comes back to be parsed, since each database spaces it its own way.
    jsonValues: q(
      ["s", "n", "b", "t", "o", "a", "e", "z"].map((p) => (d === "postgres" ? `(:${p}::jsonb)::text as ${p}` : `cast(json_extract(:${p}, '$') as char) as ${p}`)).join(", ").replace(/^/, "select "),
      ["s", "n", "b", "t", "o", "a", "e", "z"],
      "one",
      { inputs: Object.fromEntries(["s", "n", "b", "t", "o", "a", "e", "z"].map((p) => [p, { type: T.json }])) },
    ),
    // A JSON parameter the statement takes no null for: its null is JSON's null (src/pieces.ts, `schemaWriter`, and each dialect's own writer).
    jsonNull: q(d === "postgres" ? "select (:z::jsonb)::text as z" : d === "mysql" ? "select cast(json_extract(:z, '$') as char) as z" : "select json(:z) as z", ["z"], "one", { inputs: { z: { type: T.json, nullable: false } } }),
    // A timestamptz is an instant and takes a Date; a timestamp or a date has no zone and takes its text (MySQL has no timestamptz).
    times: q(
      d === "postgres"
        ? `select (:tz::timestamptz = '2026-01-02T03:04:05.006Z'::timestamptz and :named::timestamptz = '2026-01-02T03:04:05.006Z'::timestamptz) as tz, :at::timestamp::text as at, :day::date::text as day`
        : `select true as tz, date_format(cast(:at as datetime(3)), '%Y-%m-%d %H:%i:%s.%f') as at, cast(cast(:day as date) as char) as day`,
      d === "postgres" ? ["tz", "named", "at", "day"] : ["at", "day"],
      "one",
      { inputs: { tz: { type: T.timestamptz }, named: { type: T.timestamptz }, at: { type: T.timestamp }, day: { type: T.date } } },
    ),
    binary: q(d === "postgres" ? `select encode(:a::bytea, 'hex') as a, encode(:b::bytea, 'hex') as b` : `select lower(hex(:a)) as a, lower(hex(:b)) as b`, ["a", "b"], "one"),
    many: q(`select id, name from ${t("people")} order by id`, [], "many"),
    one: q(`select id, name from ${t("people")} where id = :id`, ["id"], "one"),
    maybeOne: q(`select id, name from ${t("people")} where id = :id`, ["id"], "maybeOne"),
    maybeOneOfTwo: q(`select id from ${t("people")} where id <= :id order by id`, ["id"], "maybeOne"),
    // Every row, declared at most one: Reylo's own error, from a statement without parameters.
    allAsMaybeOne: q(`select id from ${t("people")} order by id`, [], "maybeOne"),
    insert: q(`insert into ${t("scratch")} (tag, n) values (:tag, :n)`, ["tag", "n"], "none"),
    returning: q(`insert into ${t("scratch")} (tag, n) values (:tag, :n) returning tag, n`, ["tag", "n"], "one"),
    byTag: q(`select n from ${t("scratch")} where tag = :tag`, ["tag"], "one"),
    repeated: q(repeatedSql, ["id"], "one"),
    repeatedMapper: q(repeatedSql, ["id"], "one", { text: repeatedText, order: d === "postgres" ? ["id"] : ["id", "id"] }),
    syntax: q(`selec 1`, [], "many"),
    // The columns a build step writes for the statement (src/loader.ts, src/values.ts).
    typed: q(`select ${Object.keys(TYPED[d]).join(", ")} from ${t("typed")} where id = 1`, [], "one", { columns: TYPED_COLUMNS[d] }),
    // Each column of the `typed` row compared with a parameter, with the types the engine gives
    // those parameters (src/render.ts's round-trip table): the row `typed` returns goes back in.
    roundTrip: q(
      `select ${Object.keys(ROUND_TRIP[d]).map((c) => `${ROUND_TRIP_SQL[d](c)} as ${c}`).join(", ")} from ${t("typed")} where id = :id`,
      [...Object.keys(ROUND_TRIP[d]), "id"],
      "one",
      { inputs: Object.fromEntries([...Object.entries(ROUND_TRIP[d]), ["id", T.int4]].map(([c, type]) => [c, { type }])), columns: Object.keys(ROUND_TRIP[d]).map((c) => [c, "bool"]) },
    ),
    // An instant past 9999 and one before 1, which come back as `+010000-…Z` and `-000001-…Z`.
    farInstants: q(`select '10000-01-01 00:00:00+00'::timestamptz as far, '0002-01-01 00:00:00+00 BC'::timestamptz as bc`, [], "one", { columns: [["far", "timestamptz"], ["bc", "timestamptz"]] }),
    farBack: q(`select :far::timestamptz = '10000-01-01 00:00:00+00'::timestamptz as far, :bc::timestamptz = '0002-01-01 00:00:00+00 BC'::timestamptz as bc`, ["far", "bc"], "one", { inputs: { far: { type: T.timestamptz }, bc: { type: T.timestamptz } }, columns: [["far", "bool"], ["bc", "bool"]] }),
    typedBig: q(`select id, big from ${t("typed")} where id = 1`, [], "one", { columns: [["id", "int"], ["big", d === "sqlite" ? "int" : "int8"]] }),
    // MySQL: the `typed` row's BITs written into the `bits` table, read back, and found by.
    bitsInsert: q(`insert into ${t("bits")} (tag, b8, b64) values (:tag, :b8, :b64)`, ["tag", "b8", "b64"], "none", { inputs: { tag: { type: T.text }, b8: { type: MY_BIT(8) }, b64: { type: MY_BIT(64) } } }),
    bitsUpdate: q(`update ${t("bits")} set b8 = :b8, b64 = :b64 where tag = :tag`, ["b8", "b64", "tag"], "none", { inputs: { tag: { type: T.text }, b8: { type: MY_BIT(8) }, b64: { type: MY_BIT(64) } } }),
    bitsByTag: q(`select b8, b64 from ${t("bits")} where tag = :tag`, ["tag"], "one", { inputs: { tag: { type: T.text } }, columns: [["b8", "bytes"], ["b64", "bytes"]] }),
    bitsFound: q(`select tag from ${t("bits")} where b8 = :b8 and b64 = :b64 and tag = :tag`, ["b8", "b64", "tag"], "maybeOne", { inputs: { tag: { type: T.text }, b8: { type: MY_BIT(8) }, b64: { type: MY_BIT(64) } }, columns: [["tag", "text"]] }),
    // MySQL: a LIMIT's placeholder, and a BIGINT and a BIGINT UNSIGNED compared with one, each with the type the engine gives it.
    limited: q(`select id from ${t("people")} order by id limit :n`, ["n"], "many", { inputs: { n: { type: { kind: "integer", bits: 32 } } }, columns: [["id", "int"]] }),
    bigBy: q(`select id from ${t("typed")} where big = :big`, ["big"], "many", { inputs: { big: { type: { kind: "integer", bits: 64, label: "bigint" } } }, columns: [["id", "int"]] }),
    ubigBy: q(`select id from ${t("typed")} where ubig = :ubig`, ["ubig"], "many", { inputs: { ubig: { type: { kind: "integer", bits: 64, unsigned: true, label: "bigint unsigned" } } }, columns: [["id", "int"]] }),
    // A row of no type the catalog has, and an array of them, whose oids say nothing of their fields.
    anonymousRows: q(`select s, array[s] as many from (select id, big from ${t("typed")} where id = 1) s`, [], "one", { columns: [["s", ANONYMOUS_ROW], ["many", `${ANONYMOUS_ROW}[]`]] }),
    // The same rows as a subquery's array, which is empty over no rows.
    arrayOfRows: q(`select array(select s from (select id, big from ${t("typed")} where id = 1) s) as many, array(select s from (select id, big from ${t("typed")} where id = 0) s) as none`, [], "one", { columns: [["many", `${ANONYMOUS_ROW}[]`], ["none", `${ANONYMOUS_ROW}[]`]] }),
    // SQLite's column declared BIGINT, which the engine types int8.
    typedWide: q(`select id, wide from ${t("typed")} where id = 1`, [], "one", { columns: [["id", "int"], ["wide", "int8"]] }),
    // SQLite: JSON the statement builds, with the kinds the loader writes from the engine's types
    // (tests/representation.test.ts pins those types): `json` for each column a constructor
    // builds, `text` for one that holds JSON text the statement did not build.
    builtJson: q(
      `select json_object('user', json_object('id', p.id, 'name', p.name), 'scores', json((select json_group_array(json_object('id', s.id, 'score', s.score)) from people s where s.active = 1)), 'none', json((select json_group_array(s.id) from people s where s.id < 0))) as profile, json_array(p.id, p.name, p.score) as pair, json_object('n', p.name) || '' as glued, t.doc as doc from people p, typed t where p.id = 1`,
      [],
      "one",
      { columns: [["profile", "json"], ["pair", "json"], ["glued", "text"], ["doc", "text"]] },
    ),
    // The `typed` row inside JSON the statement builds, read with the plan the loader writes for it
    // (src/render.ts, `jsonNumbers`). `exact` leaves out the numbers only the JSON's own text holds exactly.
    insideJson: q(`select ${object(d, INSIDE[d])} as doc from ${t("typed")} where id = 1`, [], "one", { columns: [["doc", "json"]], nonFinite: [planOf(d, INSIDE[d])] }),
    insideParsed: q(`select ${object(d, INSIDE[d], EXACT)} as doc from ${t("typed")} where id = 1`, [], "one", { columns: [["doc", "json"]], nonFinite: [planOf(d, INSIDE[d], EXACT)] }),
    // Postgres: JSON a statement builds holding floats and a decimal that are not finite, which
    // Postgres writes there as text, beside JSON whose text is only text.
    nonFiniteJson: q(
      `select json_build_object('nan', 'NaN'::float8, 'inf', 'Infinity'::numeric, 'neg', '-Infinity'::float4, 'xs', array['NaN'::float8, 2]) as doc, jsonb_build_object('s', 'NaN') as raw`,
      [],
      "one",
      { columns: [["doc", "json"], ["raw", "json"]], nonFinite: [planOf(d, { nan: T.float8, inf: { kind: "decimal", infinity: true, nan: true, label: "numeric" }, neg: T.float8, xs: array(T.float8, "_float8") }), planOf(d, { s: T.text }) ?? null] },
    ),
    // -0 in a JSON parameter, which a `json` value keeps as written and `jsonb` makes 0; JSON of text
    // goes back in, and a NaN, which Postgres's JSON holds no number for, is refused.
    nonFiniteBack: q(`select (:z::json) ->> 'z' = '-0' as zero, :doc::jsonb is not null as doc`, ["z", "doc"], "one", { inputs: { z: { type: T.json }, doc: { type: T.json } }, columns: [["zero", "bool"], ["doc", "bool"]] }),
    // SQLite: JSON a statement builds holding infinities, which SQLite writes as a number past a double's range.
    infiniteJson: q(`select json_object('r', 1e999, 'n', -1e999) as doc`, [], "one", { columns: [["doc", "json"]] }),
    // The same passed back as a JSON parameter and read back, and -0 to a value of no declared type, which keeps its sign.
    infiniteBack: q(`select :doc as doc, :zx as zx`, ["doc", "zx"], "one", { inputs: { doc: { type: T.json }, zx: { type: { kind: "unknown" } } }, columns: [["doc", "json"], ["zx", "unknown"]] }),
    // MySQL: -0 inside a JSON parameter, which MySQL's JSON reads as the DOUBLE -0 from `-0e0` and as the integer 0 from `-0`.
    zeroBack: q(`select cast(json_extract(:doc, '$.z') as char) = '-0.0' as doc`, ["doc"], "one", { inputs: { doc: { type: T.json } }, columns: [["doc", "bool"]] }),
    dup: q(`insert into ${t("uniq")} (k) values (:k)`, ["k"], "none"),
    // A statement whose columns the database names as it prepares it, as `table t` and `select *` are, defined
    // with the table's columns in another order and without one of them; with one it no longer has; and with none
    // it has.
    moved: q(starred, [], "one", { columns: [["name", "text"], ["active", "bool"], ["id", "int"]] }),
    renamed: q(starred, [], "one", { columns: [["id", "int"], ["nick", "text"], ["name", "text"]] }),
    replaced: q(starred, [], "one", { columns: [["nick", "text"], ["years", "int"]] }),
    // A whole float past 2^53, which a driver may hand over as digits.
    wholeFloat: q(`select ${d === "postgres" ? "1152921504606846976::float8" : d === "mysql" ? "cast(1152921504606846976 as double)" : "1152921504606846976.0"} as f, ${d === "postgres" ? "-1e21::float8" : d === "mysql" ? "-1e21" : "-1e21"} as g`, [], "one", { columns: [["f", "float"], ["g", "float"]] }),
    // A write whose constraint is checked as the transaction commits.
    late: q(`insert into ${t("late")} (k) values (:k)`, ["k"], "none"),
    foreignKeys: q("pragma foreign_keys = on", [], "none"),
    checksForeignKeys: q("select foreign_keys as checked from pragma_foreign_keys", [], "one", { columns: [["checked", "int"]] }),
    // Postgres: a list of rows for db.stream(), each after `:wait` seconds.
    counted: q(`select i as id, i::int8 * 10000000000 as big, 'row ' || i as name from generate_series(1, :n::int) i where pg_sleep(:wait::float8) is not null order by i`, ["n", "wait"], "many", { readOnly: true, inputs: { n: { type: T.int4, nullable: false }, wait: { type: T.float8, nullable: false } }, columns: [["id", "int"], ["big", "int8"], ["name", "text"]] }),
  };
}

// Reylo's one representation per SQL type (src/values.ts) of the `typed` fixture's row, on every driver.
const ANONYMOUS_ROW = `(${JSON.stringify(["id", "int"])},${JSON.stringify(["big", "int8"])})`;

const TYPED: Record<Dialect, Record<string, unknown>> = {
  postgres: {
    id: 1, big: 9007199254740993n, amount: "12345678901234567890.123456789", day: "2026-10-20", at: "2026-10-20T10:00:00.123000", stamp: "2026-10-20T08:00:00.123000Z",
    doc: { a: [1, 2] }, docb: { b: true }, raw: Uint8Array.of(1, 2, 255), flag: true, f8: 2.5, tags: ["a", null, "NULL", "b,c"], ints: [1, 2, 3], moods: ["ok", "sad"], span: "P1DT2H", uid: "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
    pr: { a: 1, b: "x,y" }, pt: { x: 1.5, y: -2 }, bxs: [{ high: { x: 3, y: 4 }, low: { x: 1, y: 2 } }, { high: { x: 1, y: 1 }, low: { x: 0, y: 0 } }], seats: { lower: 1, upper: 5, bounds: "[)" }, many: [{ lower: 1n, upper: 3n, bounds: "[)" }, { lower: 5n, upper: 7n, bounds: "[)" }],
    zero: -0, nan: NaN, ninf: -Infinity, tm: "12:00:00.05", blb: Uint8Array.of(0xde, 0xad, 0x00, 0x5c, 0xef),
  },
  mysql: {
    id: 1, big: -9007199254740993n, ubig: 18446744073709551615n, amount: "1.100000000000000001", day: "2026-10-20", at: "2026-10-20T10:00:00.123", doc: { a: [1, 2] },
    bit1: true, raw: Uint8Array.of(1, 2, 255), tags: new Set(["x", "z"]), kind: "b", flag: true, yr: 2026, f8: 2.5, tm: "10:00:00", s: "hi", zero: -0, tm6: "12:00:00.050000",
    bit8: Uint8Array.of(0xc8), bit64: Uint8Array.of(0, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff),
  },
  sqlite: { id: 1, n: 5, r: 1.5, s: "hi", b: Uint8Array.of(1, 2, 255), doc: { a: [1, 2] }, flag: true, x: 7, inf: Infinity, zx: -0 },
};
const TYPED_COLUMNS: Record<Dialect, ([string, string] | [string, string, string])[]> = {
  postgres: [["id", "int"], ["big", "int8"], ["amount", "decimal"], ["day", "date"], ["at", "timestamp"], ["stamp", "timestamptz"], ["doc", "json"], ["docb", "json"], ["raw", "bytes"], ["flag", "bool"], ["f8", "float"], ["tags", "text[]"], ["ints", "int[]"], ["moods", "text[]"], ["span", "interval"], ["uid", "text"], ["pr", '(["a","int"],["b","text"])'], ["pt", "point"], ["bxs", "box[]", ";"], ["seats", "range:int"], ["many", "multirange:int8"], ["zero", "float"], ["nan", "float"], ["ninf", "float"], ["tm", "text"], ["blb", "bytes"]],
  // A BIT(1) and a TINYINT(1) column are truth values, as the engine types them (engine/mysql).
  mysql: [["id", "int"], ["big", "int8"], ["ubig", "int8"], ["amount", "decimal"], ["day", "date"], ["at", "timestamp"], ["doc", "json"], ["bit1", "bool"], ["raw", "bytes"], ["tags", "set"], ["kind", "enum"], ["flag", "bool"], ["yr", "int"], ["f8", "float"], ["tm", "text"], ["s", "text"], ["zero", "float"], ["tm6", "text"], ["bit8", "bytes"], ["bit64", "bytes"]],
  // A SQLite JSON column and truth value as the engine types them where it can tell, a column with no type unknown.
  sqlite: [["id", "int"], ["n", "int"], ["r", "float"], ["s", "text"], ["b", "bytes"], ["doc", "json"], ["flag", "bool"], ["x", "unknown"], ["inf", "float"], ["zx", "unknown"]],
};

const mood = { kind: "enum", type: { kind: "string" }, values: [{ value: "ok" }, { value: "sad" }], label: "driver_matrix.mood" };
const my = (kind: EngineType["kind"], label: string, more: object = {}) => ({ kind, ...more, label });
/** A MySQL BIT(n), as the engine types the column and a parameter compared with it or written to it. */
const MY_BIT = (n: number) => my("array", "bit", { size: { exact: n }, element: { type: { kind: "boolean" } } });
/** The parameter types the engine gives `c = :c` for each `typed` column (tests/render.test.ts, ROUND_TRIPS): on MySQL by the column it is compared with (engine/mysql `mysql_params.rs`), on SQLite by the column's affinity. */
const ROUND_TRIP: Record<Dialect, Record<string, unknown>> = {
  postgres: {
    big: T.int8, amount: { kind: "decimal", label: "numeric" }, day: T.date, at: T.timestamp, stamp: T.timestamptz, doc: { ...T.json, label: "json" }, docb: { ...T.json, label: "jsonb" }, raw: T.bytea, flag: T.bool, f8: T.float8,
    tags: array(T.text, "_text"), ints: array(T.int4, "_int4"), moods: array(mood, "driver_matrix._mood"), span: { kind: "duration", label: "interval" }, uid: { kind: "uuid", label: "uuid" },
    pr: { kind: "struct", label: "driver_matrix.pair", fields: [{ name: "a", type: T.int4, nullable: true }, { name: "b", type: T.text, nullable: true }] },
    pt: { kind: "struct", label: "point", fields: [{ name: "x", type: { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float8" } }, { name: "y", type: { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float8" } }] },
    seats: { kind: "range", subtype: T.int4, label: "int4range" },
    many: { kind: "multirange", subtype: T.int8, label: "int8multirange" },
    zero: T.float8, nan: T.float8, ninf: { kind: "float", exponent_bits: 8, mantissa_bits: 23, infinity: true, nan: true, label: "float4" }, tm: { kind: "time", tick: "1/1000000", label: "time" }, blb: { kind: "bytes", label: "driver_matrix.blob" },
  },
  mysql: {
    big: my("integer", "bigint", { bits: 64 }), ubig: my("integer", "bigint", { bits: 64, unsigned: true }), amount: my("decimal", "decimal"), day: my("date", "date"), at: my("datetime", "datetime", { tick: "1/1000000" }), doc: my("json", "json"),
    bit1: { kind: "union", members: [{ kind: "boolean" }, my("array", "bit", { element: { type: { kind: "boolean" } } })] }, raw: my("bytes", "blob"), tags: my("array", "set", { distinct: true, element: { type: { kind: "enum", type: { kind: "string" }, values: [{ value: "x" }, { value: "y" }, { value: "z" }] } } }), kind: my("enum", "enum", { type: { kind: "string" }, values: [{ value: "a" }, { value: "b" }] }),
    flag: my("integer", "tinyint(1)", { bits: 8 }), yr: my("integer", "year", { bits: 16, min: "0", max: "2155" }), f8: my("float", "double", { exponent_bits: 11, mantissa_bits: 52 }), tm: my("duration", "time", { max: "PT838H59M59S", tick: "1/1000000" }), s: my("string", "varchar"),
    zero: my("float", "double", { exponent_bits: 11, mantissa_bits: 52 }), tm6: my("duration", "time", { max: "PT838H59M59S", tick: "1/1000000" }),
    bit8: MY_BIT(8), bit64: MY_BIT(64),
  },
  sqlite: {
    n: { kind: "integer", bits: 64 }, r: { kind: "float", exponent_bits: 11, mantissa_bits: 52, infinity: true }, s: { kind: "string", encoding: "UTF-8", ill_formed: true }, b: { kind: "bytes" },
    flag: { kind: "union", label: "BOOLEAN", members: [{ kind: "integer", bits: 64 }, { kind: "float", exponent_bits: 11, mantissa_bits: 52, infinity: true }, { kind: "string", encoding: "UTF-8", ill_formed: true }, { kind: "bytes" }] },
    x: { kind: "unknown" },
    inf: { kind: "float", exponent_bits: 11, mantissa_bits: 52, infinity: true },
  },
};
/** The type of each `typed` column a document can hold, as the engine gives it: a parameter's but where the column's says more. SQLite refuses a BLOB there. */
const INSIDE: Record<Dialect, Record<string, unknown>> = {
  postgres: { ...ROUND_TRIP.postgres, amount: { kind: "decimal", infinity: true, nan: true, label: "numeric" } },
  mysql: { ...ROUND_TRIP.mysql, at: my("datetime", "datetime", { tick: "1/1000" }), bit1: MY_BIT(1), tm: my("duration", "time", { max: "PT838H59M59S", tick: "1" }) },
  sqlite: { n: ROUND_TRIP.sqlite.n, r: ROUND_TRIP.sqlite.r, s: ROUND_TRIP.sqlite.s, flag: ROUND_TRIP.sqlite.flag, x: T.json, inf: ROUND_TRIP.sqlite.inf, wide: { kind: "union", label: "BIGINT", members: [{ kind: "integer", bits: 64 }, { kind: "float", exponent_bits: 11, mantissa_bits: 52, infinity: true }] } },
};
/** The columns whose digits past a double's only the JSON's own text holds. */
const EXACT = ["big", "ubig", "amount"];
const without = (types: Record<string, unknown>, left: readonly string[]) => Object.entries(types).filter(([c]) => !left.includes(c));
/** The statement's object of the columns. */
const object = (d: Dialect, types: Record<string, unknown>, left: readonly string[] = []) => `${d === "postgres" ? "json_build_object" : "json_object"}(${without(types, left).map(([c]) => `'${c}', ${c}`).join(", ")})`;
/** How a document of the columns is read. */
const planOf = (d: Dialect, types: Record<string, unknown>, left: readonly string[] = []) =>
  jsonNumbers({ kind: "json_encoded", value: { type: { kind: "struct", fields: without(types, left).map(([name, type]) => ({ name, type: type as EngineType, nullable: true })) } } }, d);
/** D1's jobs, which get each row as JSON from the binding, so a REAL's infinity as null and -0 as 0. */
const d1Json = (ctx: Ctx) => /^miniflare D1\b|^drizzle-orm \(d1\)/.test(ctx.job.pkg);
const D1_JSON: Record<string, unknown> = { inf: null, zx: 0 };
// An array goes back in without its NULL elements, which a parameter refuses (src/render.ts).
const ROUND_TRIP_ARRAYS = new Set(["tags", "ints", "moods"]);
/** The comparison for each column: Postgres's json has no `=`, and MySQL's JSON column is compared with json_extract of the JSON parameter. */
const ROUND_TRIP_SQL: Record<Dialect, (c: string) => string> = {
  // A point has no `=`: `~=` is its "same as". A row value's `=` reads an uncast parameter as an anonymous record, which Postgres takes no input of.
  // -0 equals 0, so its sign is compared as its text.
  postgres: (c) => (c === "doc" ? `doc::jsonb = :doc::jsonb` : c === "pt" ? `pt ~= :pt` : c === "pr" ? `pr = :pr::driver_matrix.pair` : c === "zero" ? `zero::text = (:zero::float8)::text` : ROUND_TRIP_ARRAYS.has(c) ? `array_remove(${c}, null) = :${c}` : `${c} = :${c}`),
  mysql: (c) => (c === "doc" ? `doc = json_extract(:doc, '$')` : c === "zero" ? `cast(zero as char) = cast(:zero as char)` : `${c} = :${c}`),
  sqlite: (c) => `${c} = :${c}`,
};

/** A value with its JavaScript type spelled out, so that 1 and "1", or a Buffer and a Uint8Array of the same bytes, compare as they are. */
function typedValue(v: unknown): unknown {
  if (v === null || v === undefined) return v ?? null;
  if (v instanceof Date) return `Date(${Number.isNaN(v.getTime()) ? "Invalid" : v.toISOString()})`;
  if (v instanceof Uint8Array) return `Uint8Array(${[...v]})`;
  if (v instanceof Set) return { Set: [...v].map(typedValue) };
  if (Array.isArray(v)) return v.map(typedValue);
  if (typeof v === "object") return Object.fromEntries(Object.keys(v).sort().map((k) => [k, typedValue((v as Record<string, unknown>)[k])]));
  return `${typeof v}(${Object.is(v, -0) ? "-0" : String(v)})`;
}
function typedEq(actual: unknown, expected: unknown, what: string): void {
  const a = JSON.stringify(typedValue(actual));
  const b = JSON.stringify(typedValue(expected));
  if (a !== b) throw new Mismatch(`${what}: expected ${b}, got ${oneLine(a, 600)}`);
}

const PEOPLE = [
  { id: 1, name: "ada" },
  { id: 2, name: "bob" },
  { id: 3, name: "cy" },
];

let tagCounter = 0;
const runId = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
function newTag(ctx: Ctx, scenario: string): string {
  return `${ctx.job.pkg}@${ctx.job.version}/${ctx.shape.name}/${scenario}/${runId}/${++tagCounter}`.slice(0, 190);
}

// ---------------------------------------------------------------------------------------------
// Scenarios

type Scenario = {
  id: string;
  /** "client" scenarios run inside shape.scope; "tx" ones use shape.tx; "syncTx" ones use shape.syncTx; "scoped" ones open shape.scope themselves, so as to read what is stored once it has ended; "stream" ones run inside the scope of a pool of one connection. */
  on: "client" | "tx" | "syncTx" | "scoped" | "stream";
  dialects?: Dialect[];
  /** Only for the clients whose adapter answers through a promise. */
  async?: true;
  /** Only outside a transaction of the shape's own: the scenario's is the one that commits. */
  outermost?: true;
  run(ctx: Ctx, client: Client, q: ReturnType<typeof queries>): Promise<string | void>;
};

// Postgres: an array of each built-in element whose value is an array (a segment, a polygon, a
// multirange) or an object (a box, a point, a range), and of one that is neither, at depths 1 to 3,
// read and passed back under `allow_nested_arrays` (`nestedArrays`), each parameter of its type.
const float8 = { kind: "float", exponent_bits: 11, mantissa_bits: 52, label: "float8" };
const point = { kind: "struct", label: "point", fields: [{ name: "x", type: float8 }, { name: "y", type: float8 }] };
const NESTED: [name: string, element: object, text: string][] = [
  ["lseg", { kind: "array", label: "lseg", size: { exact: 2 }, element: { type: point } }, "[(0,0),(1,1)]"],
  ["polygon", { kind: "array", label: "polygon", size: { min: 1 }, element: { type: point } }, "((0,0),(1,1),(1,0))"],
  ["int4multirange", { kind: "multirange", label: "int4multirange", subtype: T.int4 }, "{[1,3),[5,7)}"],
  ["box", { kind: "struct", label: "box", fields: [{ name: "high", type: point }, { name: "low", type: point }] }, "(1,1),(0,0)"],
  ["point", point, "(1,2)"],
  ["int4range", { kind: "range", label: "int4range", subtype: T.int4 }, "[1,3)"],
  ["int4", T.int4, "7"],
];
const nestedQueries = new Map<string, { read: any; back: any }>();
function nestedQuery(name: string, element: object, text: string, depth: number) {
  const key = `${name} ${depth}`;
  let found = nestedQueries.get(key);
  if (found === undefined) {
    const type = array(element, `_${name}`);
    const delim = name === "box" ? ";" : ",";
    let literal = `"${text}"`;
    for (let d = 0; d < depth; d++) literal = `{${literal}${delim}${literal}}`;
    const value = `'${literal}'::${name}[]`;
    const kind = columnKind(type as never, "postgres");
    const extra = delim === "," ? {} : { delimiter: delim };
    found = {
      read: defineQuery<any, any, any, any>({ dialect: "postgres", ...handWritten(`select ${value} as a`, "postgres", []), cardinality: "one", columns: [delim === "," ? ["a", kind] : ["a", kind, delim]], nestedArrays: true }),
      back: defineQuery<any, any, any, any>({ dialect: "postgres", ...handWritten(`select (:p::${name}[])::text = (${value})::text as same`, "postgres", ["p"]), cardinality: "one", inputs: { p: { type, ...extra } }, columns: [["same", "bool"]], nestedArrays: true }),
    };
    nestedQueries.set(key, found);
  }
  return found;
}

const SENTINEL = "dm-sentinel-rollback";
export function sentinel(): Error {
  return new Error(SENTINEL);
}
export function isSentinel(e: unknown): boolean {
  return e instanceof Error && e.message.includes(SENTINEL);
}
export function ignoreSentinel(e: unknown): void {
  if (!isSentinel(e)) throw e;
}

/** An INSERT with its values written into the text, so the statement takes no parameters. */
function literalInsert(d: Dialect, tag: string, n: number) {
  const table = d === "sqlite" ? "scratch" : "driver_matrix.scratch";
  return defineQuery<any, any, any, any>({ dialect: d, ...handWritten(`insert into ${table} (tag, n) values ('${tag.replace(/'/g, "''")}', ${n})`, d, []), cardinality: "none" });
}

const S9 = "S9 unsupported client: reylo(client) or each statement is refused with reylo's TypeError, and nothing is written";

export const SCENARIOS: Scenario[] = [
  {
    id: "S0 run() and try() return the value and throw on a client that answers at once, and return a promise and reject on every other",
    on: "client",
    async run(ctx, client, q) {
      const db = ctx.db(client);
      const via = spy(client);
      const rows = answered(ctx, "run()", () => db.run(q.many));
      eq(await rows, PEOPLE, "rows");
      const dispatched = via.stop();
      eq(await answered(ctx, "try()", () => db.try(q.many)), { value: PEOPLE }, "try()'s value");
      // The syntax error last: on Postgres it aborts the transaction a shape runs in. On a client that answers at once, run() throws it here and now.
      let failed: unknown;
      try {
        failed = db.run(q.syntax);
      } catch (e) {
        if (ctx.kind === "async") throw new Violation(`run() threw synchronously on a failing statement; expected a rejected promise: ${describe(e)}`);
        return `reylo called ${dispatched}; run returned the value and threw on a failing statement`;
      }
      if (ctx.kind === "sync") {
        if (isThenable(failed)) failed.then(() => {}, () => {});
        throw new Violation("run() did not throw on a failing statement");
      }
      if (!isThenable(failed)) throw new Violation(`run() returned ${typeof failed} on a failing statement; expected a rejected promise`);
      await thrownBy(async () => failed, "a statement with a syntax error");
      return `reylo called ${dispatched}; run returned a promise and rejected on a failing statement`;
    },
  },
  {
    id: "S1a params: int, text, bool, null",
    on: "client",
    async run(ctx, client, q) {
      const d = ctx.job.dialect;
      // SQLite has no boolean type (reylo types the column as a number, and better-sqlite3 and node:sqlite refuse a JS boolean).
      const row = await call(ctx, q.params, client, { i: 1, t: "ada", b: d === "sqlite" ? 1 : true, nul: null });
      eq(row, { id: 1, name: "ada", active: true, score: 10 }, "row");
    },
  },
  {
    id: "S1b omitted param (undefined) binds NULL",
    on: "client",
    async run(ctx, client, q) {
      const rows = await call(ctx, q.omitted, client, { i: 1 });
      eq(rows, [{ id: 1 }], "rows");
    },
  },
  {
    id: "S1c binary params: a plain Uint8Array and a view into a larger buffer bind as their bytes",
    on: "client",
    async run(ctx, client, q) {
      // Not Buffers: what TextEncoder and crypto.getRandomValues return. mariadb writes such a
      // value as JSON ({"0":1,"1":2,"2":255}) unless reylo hands it a Buffer.
      const plain = Uint8Array.of(1, 2, 255);
      const view = new Uint8Array([9, 1, 2, 255, 9]).subarray(1, 4);
      eq(await call(ctx, q.binary, client, { a: plain, b: view }), { a: "0102ff", b: "0102ff" }, "hex of the bound bytes");
    },
  },
  {
    id: "S1d array params: = any(:ids) over an int and a text array",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client, q) {
      // Bun.sql binds no JavaScript array, so reylo hands it the array's literal text.
      eq(await call(ctx, q.list, client, { ids: [1, 3, 4], names: ["ada", "cy", 'say "hi" \\ {x,y}'] }), [PEOPLE[0], PEOPLE[2]].map(({ id }) => ({ id })), "rows");
    },
  },
  {
    id: "S1e JSON params: an array bound to :a::jsonb is stored as that JSON array",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client, q) {
      // pg writes any array as an array literal, so `[]` became `{}` and `[1]` an error; reylo
      // sends it the JSON text, and leaves the array to the drivers that bind it as JSON.
      eq(await call(ctx, q.jsonArrays, client, { a: [1, { k: 'say "hi"' }, null], e: [] }), { a: '[1, {"k": "say \\"hi\\""}, null]', e: "[]" }, "the stored JSON");
    },
  },
  {
    id: "S1g JSON params: a string, a number, a boolean, JSON text, an object and arrays are stored as their JSON, null as NULL",
    on: "client",
    dialects: ["postgres", "mysql"],
    async run(ctx, client, q) {
      // Reylo binds a JSON parameter's value as its JSON text. Left to themselves, pg and mariadb
      // passed a string through as raw JSON text, mariadb expanded an array into a list, and
      // postgres.js and Bun.sql typed a boolean (Bun.sql a number too) by its JavaScript type.
      const values = { s: 'say "hi"', n: 5, b: true, t: '{"a":1}', o: { k: [1, null] }, a: [1, 2], e: [], z: null };
      const row = (await call(ctx, q.jsonValues, client, values)) as Record<string, string | null>;
      eq(Object.fromEntries(Object.entries(row).map(([k, v]) => [k, v == null ? v : JSON.parse(v)])), values, "the stored JSON, parsed");
    },
  },
  {
    id: "S1i JSON null: a JSON parameter the statement takes no null for is stored as JSON's null for null, and is refused when left out",
    on: "client",
    async run(ctx, client, q) {
      // Every driver gets the JSON text `null`; Bun.sql, which serializes a JSON parameter itself,
      // gets an object whose toJSON() returns null.
      eq(await call(ctx, q.jsonNull, client, { z: null }), { z: "null" }, "row");
      let refused: unknown = null;
      try {
        await call(ctx, q.jsonNull, client, {});
      } catch (e) {
        refused = e;
      }
      if (!(refused instanceof TypeError) || !/^Parameter "z" is missing, and the statement takes no null for it/.test(refused.message)) throw new Mismatch(`not the refusal of a JSON parameter left out: ${describe(refused)}`);
    },
  },
  {
    id: "S1h date and time params: a timestamptz takes its zoned text, timestamp and date their text, and a Date for any of them is refused before the driver is called",
    on: "client",
    dialects: ["postgres", "mysql"],
    async run(ctx, client, q) {
      // The drivers wrote a Date's wall-clock time in the app's zone (pg, mysql2), the server's
      // (postgres.js) or UTC (PGlite, Bun.sql), and Bun.sql's `date` failed in every zone.
      // postgres.js read a date or time string through new Date(): the timestamp moved by the
      // app's offset, and the zone name failed with "Invalid time value".
      const at = "2026-01-02 03:04:05.006";
      const row = await call(ctx, q.times, client, { tz: "2026-01-02T03:04:05.006Z", named: "2026-01-02 12:04:05.006 Asia/Tokyo", at, day: "2026-01-02" });
      eq({ ...row, tz: Boolean(Number(row.tz)) }, { tz: true, at: ctx.job.dialect === "postgres" ? at : `${at}000`, day: "2026-01-02" }, "row");
      // A Date is refused for a date and, since 2026-10-20, for a
      // timestamptz too, which takes the zoned text run returns for one.
      const refusals: [Record<string, unknown>, RegExp][] = [[{ tz: "1970-01-01T00:00:00Z", named: "2026-01-02T03:04:05Z", at, day: new Date(Date.UTC(2026, 0, 2)) }, /^Parameter "day" has no time zone, so it takes the wall-clock text .*not a Date/]];
      if (ctx.job.dialect === "postgres") refusals.push([{ tz: new Date(0), named: "2026-01-02T03:04:05Z", at, day: "2026-01-02" }, /^Parameter "tz" is a timestamptz, .*not a Date: pass date\.toISOString\(\)/]);
      for (const [params, message] of refusals) {
        const sent = spy(client);
        let refused: unknown = null;
        try {
          await call(ctx, q.times, client, params);
        } catch (e) {
          refused = e;
        }
        const called = sent.stop();
        if (!(refused instanceof TypeError) || !message.test(refused.message)) throw new Violation(`a Date was not refused with reylo's TypeError ${message}: ${describe(refused)}`);
        if (!called.startsWith("no method") && !called.startsWith("the client as a function")) throw new Violation(`reylo called ${called} before refusing the Date`);
      }
    },
  },
  {
    id: "S1f array params: bool[], timestamptz[] and bytea[]",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client, q) {
      // postgres.js types an array by its first element, and Bun.sql binds none.
      const row = await call(ctx, q.typedArrays, client, { b: [true, false], d: ["2026-01-02T03:04:05.006Z"], x: [Uint8Array.of(1, 2), Uint8Array.of(255)] });
      eq(row, { b: "{t,f}", d: "1767323045.006000", x: "{0102,ff}" }, "row");
    },
  },
  {
    id: "S2a many: 3 rows",
    on: "client",
    async run(ctx, client, q) {
      eq(await call(ctx, q.many, client), PEOPLE, "rows");
    },
  },
  {
    id: "S2b one: the row",
    on: "client",
    async run(ctx, client, q) {
      eq(await call(ctx, q.one, client, { id: 2 }), PEOPLE[1], "row");
    },
  },
  {
    id: "S2c maybeOne: zero rows gives null",
    on: "client",
    async run(ctx, client, q) {
      const r = await call(ctx, q.maybeOne, client, { id: 999 });
      if (r !== null) throw new Mismatch(`expected null, got ${oneLine(safeJson(r))}`);
    },
  },
  {
    id: "S2d maybeOne: two rows throw reylo's error",
    on: "client",
    async run(ctx, client, q) {
      try {
        const r = await call(ctx, q.maybeOneOfTwo, client, { id: 2 });
        throw new Mismatch(`expected reylo's "at most one row" error, got ${oneLine(safeJson(r))}`);
      } catch (e) {
        if (e instanceof Mismatch || e instanceof Violation) throw e;
        if (!(e instanceof Error) || !/Expected at most one row, got 2/.test(e.message)) throw new Mismatch(`wrong error: ${describe(e)}`);
      }
    },
  },
  {
    id: "S3 write without RETURNING (none), then a separate read",
    on: "client",
    async run(ctx, client, q) {
      const tag = newTag(ctx, "S3");
      const r = await call(ctx, q.insert, client, { tag, n: 3 });
      if (r !== undefined) throw new Mismatch(`expected undefined for cardinality none, got ${oneLine(safeJson(r))}`);
      // Inside a transaction scope the row is not committed yet, so read it through the same client.
      eq(await call(ctx, q.byTag, client, { tag }), { n: 3 }, "read back through reylo");
      if (!ctx.shape.inTransaction) eq(await ctx.job.count(tag), 1, "raw count");
    },
  },
  {
    id: "S13 batch(): where the driver has a batch of its own, one batch that writes all of it or none; elsewhere reylo(client) has none",
    on: "client",
    async run(ctx, client, q) {
      const db = ctx.db(client);
      if (!ctx.shape.batch) {
        if (db.batch !== undefined) throw new Violation("reylo(client) has a batch() the driver has nothing to run with");
        return "not offered";
      }
      const tag = newTag(ctx, "S13");
      if (ctx.shape.batch === "refused") {
        const e = await thrownBy(async () => answered(ctx, "batch()", () => db.batch([q.insert.bindParams({ tag, n: 13 })])), "batch() on a client with no batch of its own");
        if (!(e instanceof TypeError) || !/batch\(\)/.test(e.message) || /is not a function/.test(e.message)) throw new Violation(`batch() on a client with no batch of its own was not refused with reylo's TypeError: ${describe(e)}`);
        return `refused: ${oneLine(e.message, 200)}`;
      }
      const via = spy(client);
      const results = await answered(ctx, "batch()", () => db.batch([literalInsert(ctx.job.dialect, tag, 13).bindParams(), q.insert.bindParams({ tag, n: 14 }), q.many.bindParams(), q.one.bindParams({ id: 2 })]));
      const called = via.stop();
      eq(results, [undefined, undefined, PEOPLE, PEOPLE[1]], "each result");
      // Inside a transaction the batch is the transaction's, which decides what is kept.
      if (ctx.shape.inTransaction) return `reylo called ${called}`;
      eq(await ctx.job.count(tag), 2, "raw count");
      const failed = newTag(ctx, "S13f");
      const e = await thrownBy(async () => answered(ctx, "batch()", () => db.batch([literalInsert(ctx.job.dialect, failed, 1).bindParams(), q.insert.bindParams({ tag: failed, n: 2 }), q.syntax.bindParams()])), "a batch whose last statement has a syntax error");
      expectDriverError(e, ctx.job.dialect, "syntax");
      eq(await ctx.job.count(failed), 0, "raw count after a batch whose last statement failed");
      return `reylo called ${called}; a failing statement left the batch unwritten`;
    },
  },
  {
    id: "S3n write without parameters (none), then a separate read",
    on: "client",
    async run(ctx, client) {
      const tag = newTag(ctx, "S3n");
      const r = await call(ctx, literalInsert(ctx.job.dialect, tag, 7), client);
      if (r !== undefined) throw new Mismatch(`expected undefined for cardinality none, got ${oneLine(safeJson(r))}`);
      if (!ctx.shape.inTransaction) eq(await ctx.job.count(tag), 1, "raw count");
    },
  },
  {
    id: "S4 INSERT ... RETURNING",
    on: "client",
    dialects: ["postgres", "sqlite"],
    async run(ctx, client, q) {
      const tag = newTag(ctx, "S4");
      eq(await call(ctx, q.returning, client, { tag, n: 4 }), { tag, n: 4 }, "returned row");
    },
  },
  {
    id: "S5a repeated :id (runtime lexer)",
    on: "client",
    async run(ctx, client, q) {
      eq(await call(ctx, q.repeated, client, { id: 3 }), PEOPLE[2], "row");
    },
  },
  {
    id: "S5b repeated :id (mapper text/order)",
    on: "client",
    async run(ctx, client, q) {
      eq(await call(ctx, q.repeatedMapper, client, { id: 3 }), PEOPLE[2], "row");
    },
  },
  {
    id: "S6a syntax error rejects with the driver's error",
    on: "client",
    async run(ctx, client, q) {
      try {
        const r = await call(ctx, q.syntax, client);
        throw new Mismatch(`expected a syntax error, got ${oneLine(safeJson(r))}`);
      } catch (e) {
        return expectDriverError(e, ctx.job.dialect, "syntax");
      }
    },
  },
  {
    id: "S6b unique violation rejects with the driver's error",
    on: "client",
    async run(ctx, client, q) {
      try {
        const r = await call(ctx, q.dup, client, { k: "taken" });
        throw new Mismatch(`expected a unique violation, got ${oneLine(safeJson(r))}`);
      } catch (e) {
        return expectDriverError(e, ctx.job.dialect, "dup");
      }
    },
  },
  {
    id: "S6c try: a unique violation resolves to the database's error, read the same on every driver",
    on: "client",
    async run(ctx, client, q) {
      return expectQueryError(await callTry(ctx, q.dup, client, { k: "taken" }), ctx.job, "dup");
    },
  },
  {
    id: "S6d try: rows resolve to the value; Reylo's own error rejects; a syntax error resolves to the database's error",
    on: "client",
    async run(ctx, client, q) {
      // The error last: on Postgres it aborts the transaction a shape runs in.
      const ok = await callTry(ctx, q.many, client);
      if (!ok || "error" in ok) throw new Mismatch(`expected { value }, got ${oneLine(safeJson(plainResult(ok)))}`);
      eq(ok.value, PEOPLE, "value");
      try {
        const r = await callTry(ctx, q.allAsMaybeOne, client);
        throw new Mismatch(`expected reylo's "at most one row" error to reject, got ${oneLine(safeJson(plainResult(r)))}`);
      } catch (e) {
        if (e instanceof Mismatch || e instanceof Violation) throw e;
        if (!(e instanceof Error) || !/Expected at most one row, got 3/.test(e.message)) throw new Mismatch(`wrong error: ${describe(e)}`);
      }
      return expectQueryError(await callTry(ctx, q.syntax, client), ctx.job, "syntax");
    },
  },
  {
    id: "S7a tx: write then commit is visible",
    on: "tx",
    async run(ctx, _client, q) {
      const tag = newTag(ctx, "S7a");
      await ctx.shape.tx!.commit((c) => call(ctx, q.insert, c, { tag, n: 1 }));
      eq(await ctx.job.count(tag), 1, "raw count after commit");
    },
  },
  {
    id: "S7b tx: write then rollback is not visible",
    on: "tx",
    async run(ctx, _client, q) {
      const tag = newTag(ctx, "S7b");
      await ctx.shape.tx!.rollback((c) => call(ctx, q.insert, c, { tag, n: 1 }));
      eq(await ctx.job.count(tag), 0, "raw count after rollback");
    },
  },
  {
    id: "S7c tx: savepoint rollback keeps the outer write",
    on: "tx",
    async run(ctx, _client, q) {
      if (!ctx.shape.tx!.savepoint) return "skip: no savepoint API on this shape";
      const outer = newTag(ctx, "S7c-outer");
      const inner = newTag(ctx, "S7c-inner");
      await ctx.shape.tx!.savepoint(
        (c) => call(ctx, q.insert, c, { tag: outer, n: 1 }),
        (c) => call(ctx, q.insert, c, { tag: inner, n: 2 }),
      );
      eq([await ctx.job.count(outer), await ctx.job.count(inner)], [1, 0], "raw counts [outer, inner]");
    },
  },
  {
    id: "S7d tx: a failing statement rolls the transaction back",
    on: "tx",
    async run(ctx, _client, q) {
      const tag = newTag(ctx, "S7d");
      let err: unknown = null;
      try {
        await ctx.shape.tx!.failing(async (c) => {
          await call(ctx, q.insert, c, { tag, n: 1 });
          await call(ctx, q.dup, c, { k: "taken" });
        });
      } catch (e) {
        err = e;
      }
      if (err === null) throw new Mismatch("the transaction did not reject");
      const seen = expectDriverError(err, ctx.job.dialect, "dup");
      eq(await ctx.job.count(tag), 0, "raw count after the failed transaction");
      return seen;
    },
  },
  {
    id: "S7n tx: a write without parameters, then commit, is visible",
    on: "tx",
    async run(ctx, _client) {
      const tag = newTag(ctx, "S7n");
      await ctx.shape.tx!.commit((c) => call(ctx, literalInsert(ctx.job.dialect, tag, 1), c));
      eq(await ctx.job.count(tag), 1, "raw count after commit");
    },
  },
  {
    id: "S7a tx: write then commit is visible",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const tag = newTag(ctx, "S7a");
      const trap = promiseTrap();
      db.transaction(() => {
        trap.check(on.run(q.insert, { tag, n: 1 }));
      })();
      trap.assertNone();
      eq(await ctx.job.count(tag), 1, "raw count after commit");
    },
  },
  {
    id: "S7b tx: write then rollback is not visible",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const tag = newTag(ctx, "S7b");
      const trap = promiseTrap();
      try {
        db.transaction(() => {
          trap.check(on.run(q.insert, { tag, n: 1 }));
          throw sentinel();
        })();
      } catch (e) {
        ignoreSentinel(e);
      }
      trap.assertNone();
      eq(await ctx.job.count(tag), 0, "raw count after rollback");
    },
  },
  {
    id: "S7c tx: savepoint rollback keeps the outer write",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const outer = newTag(ctx, "S7c-outer");
      const inner = newTag(ctx, "S7c-inner");
      const trap = promiseTrap();
      db.transaction(() => {
        trap.check(on.run(q.insert, { tag: outer, n: 1 }));
        try {
          // A transaction function called inside another runs as a savepoint.
          db.transaction(() => {
            trap.check(on.run(q.insert, { tag: inner, n: 2 }));
            throw sentinel();
          })();
        } catch (e) {
          ignoreSentinel(e);
        }
      })();
      trap.assertNone();
      eq([await ctx.job.count(outer), await ctx.job.count(inner)], [1, 0], "raw counts [outer, inner]");
    },
  },
  {
    id: "S7d tx: a failing statement rolls the transaction back",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const tag = newTag(ctx, "S7d");
      const trap = promiseTrap();
      let err: unknown = null;
      try {
        db.transaction(() => {
          trap.check(on.run(q.insert, { tag, n: 1 }));
          trap.check(on.run(q.dup, { k: "taken" }));
        })();
      } catch (e) {
        err = e;
      }
      const leaked = await trap.settle();
      const count = await ctx.job.count(tag);
      if (err === null) {
        throw new Mismatch(`transaction() did not throw, so it committed (raw count ${count})${leaked.length ? `; run() returned promises and the error arrived as a rejection instead: ${leaked.join("; ")}` : ""}`);
      }
      const seen = expectDriverError(err, ctx.job.dialect, "dup");
      eq(count, 0, "raw count after the failed transaction");
      return seen;
    },
  },
  {
    id: "S7e tx: a read inside transaction(fn) is usable synchronously",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const tag = newTag(ctx, "S7e");
      const got = db.transaction(() => {
        on.run(q.insert, { tag, n: 5 });
        const row = on.run(q.byTag, { tag });
        if (isThenable(row)) {
          (row as Promise<unknown>).then(
            () => {},
            () => {},
          );
          return "a promise";
        }
        return row;
      })();
      if (got === "a promise") throw new Violation("run() returned a promise inside transaction(fn); the row is not usable there");
      eq(got, { n: 5 }, "row read inside the transaction");
    },
  },
  {
    id: "S14a transaction(): a commit keeps the writes, and resolves to what the callback returned",
    on: "scoped",
    async run(ctx, scope, q) {
      const tag = newTag(ctx, "S14a");
      const got = await scope((client) =>
        transact(ctx, client, function* (tx) {
          yield tx.run(q.insert, { tag, n: 14 });
          const row = yield tx.run(q.byTag, { tag });
          const people = yield tx.run(q.many);
          return { row, people };
        }),
      );
      eq(got, { row: { n: 14 }, people: PEOPLE }, "what the callback returned");
      eq(await ctx.job.count(tag), 1, "raw count after commit");
    },
  },
  {
    id: "S14b transaction(): a throw undoes the writes and passes on, and the client goes on after it",
    on: "scoped",
    async run(ctx, scope, q) {
      const [undone, after] = [newTag(ctx, "S14b"), newTag(ctx, "S14b-after")];
      await scope(async (client) => {
        const own = sentinel();
        const e = await thrownBy(
          () =>
            transact(ctx, client, function* (tx) {
              yield tx.run(q.insert, { tag: undone, n: 1 });
              throw own;
            }),
          "a transaction whose callback throws",
        );
        if (e !== own) throw new Mismatch(`the transaction failed with another error than the callback's own: ${describe(e)}`);
        await call(ctx, q.insert, client, { tag: after, n: 2 });
      });
      eq([await ctx.job.count(undone), await ctx.job.count(after)], [0, 1], "raw counts [undone, written after it]");
    },
  },
  {
    id: "S14c transaction(): a nested one that fails undoes itself alone, and the one around it commits",
    on: "scoped",
    async run(ctx, scope, q) {
      const [before, failed, kept, deep, after] = ["before", "failed", "kept", "deep", "after"].map((n) => newTag(ctx, `S14c-${n}`)) as [string, string, string, string, string];
      let inner: unknown;
      await scope((client) =>
        transact(ctx, client, function* (tx) {
          yield tx.run(q.insert, { tag: before, n: 1 });
          try {
            yield tx.transaction(function* (own) {
              yield own.run(q.insert, { tag: failed, n: 2 });
              yield own.run(q.dup, { k: "taken" });
            });
          } catch (e) {
            inner = e;
          }
          yield tx.transaction(function* (own) {
            yield own.run(q.insert, { tag: kept, n: 3 });
            yield own.transaction(function* (last) {
              yield last.run(q.insert, { tag: deep, n: 4 });
            });
          });
          yield tx.run(q.insert, { tag: after, n: 5 });
        }),
      );
      if (inner === undefined) throw new Mismatch("the nested transaction whose statement failed did not fail");
      const seen = expectDriverError(inner, ctx.job.dialect, "dup");
      const counts: number[] = [];
      for (const tag of [before, failed, kept, deep, after]) counts.push(await ctx.job.count(tag));
      eq(counts, [1, 0, 1, 1, 1], "raw counts [before, in the one that failed, in one that did not, in one inside that, after]");
      return seen;
    },
  },
  {
    id: "S14d transaction(): tx.try() of a failing statement gives the database's error, and the transaction carries on",
    on: "scoped",
    async run(ctx, scope, q) {
      const [before, after] = [newTag(ctx, "S14d-before"), newTag(ctx, "S14d-after")];
      const [dup, syntax, ok] = (await scope((client) =>
        transact(ctx, client, function* (tx) {
          yield tx.run(q.insert, { tag: before, n: 1 });
          const dup = yield tx.try(q.dup, { k: "taken" });
          const syntax = yield tx.try(q.syntax);
          const ok = yield tx.try(q.one, { id: 2 });
          yield tx.run(q.insert, { tag: after, n: 2 });
          return [dup, syntax, ok];
        }),
      )) as [unknown, unknown, unknown];
      const seen = expectQueryError(dup, ctx.job, "dup");
      expectQueryError(syntax, ctx.job, "syntax");
      eq(ok, { value: PEOPLE[1] }, "a later try()");
      eq([await ctx.job.count(before), await ctx.job.count(after)], [1, 1], "raw counts [before, after]");
      return seen;
    },
  },
  {
    id: "S14e transaction(): a failing tx.run() the callback caught ends it on Postgres, which keeps nothing and says so, and nothing but itself elsewhere",
    on: "scoped",
    async run(ctx, scope, q) {
      const [before, after] = [newTag(ctx, "S14e-before"), newTag(ctx, "S14e-after")];
      let ended: unknown;
      await scope(async (client) => {
        const work = () =>
          transact(ctx, client, function* (tx) {
            yield tx.run(q.insert, { tag: before, n: 1 });
            try {
              yield tx.run(q.dup, { k: "taken" });
            } catch {}
            if (ctx.job.dialect !== "postgres") yield tx.run(q.insert, { tag: after, n: 2 });
          });
        if (ctx.job.dialect === "postgres") ended = await thrownBy(work, "a Postgres transaction in which a statement failed");
        else await work();
      });
      eq([await ctx.job.count(before), await ctx.job.count(after)], ctx.job.dialect === "postgres" ? [0, 0] : [1, 1], "raw counts [before, after]");
      if (ctx.job.dialect !== "postgres") return;
      if (!(ended instanceof TransactionError)) throw new Mismatch(`expected reylo's TransactionError, got ${describe(ended)}`);
      return `TransactionError: ${oneLine(ended.message, 120)}`;
    },
  },
  {
    id: "S14f transaction(): one opened inside the app's own transaction, and one nested in it, are undone by the app's rollback with what the app wrote",
    on: "tx",
    async run(ctx, _client, q) {
      const tags = ["app", "inside", "nested", "after"].map((n) => newTag(ctx, `S14f-${n}`)) as [string, string, string, string];
      const [app, inside, nested, after] = tags;
      await ctx.shape.tx!
        .failing(async (c) => {
          await call(ctx, q.insert, c, { tag: app, n: 1 });
          await transact(ctx, c, function* (tx) {
            yield tx.run(q.insert, { tag: inside, n: 2 });
            yield tx.transaction(function* (own) {
              yield own.run(q.insert, { tag: nested, n: 3 });
            });
          });
          await call(ctx, q.insert, c, { tag: after, n: 4 });
          throw sentinel();
        })
        .catch(ignoreSentinel);
      const counts: number[] = [];
      for (const tag of tags) counts.push(await ctx.job.count(tag));
      eq(counts, [0, 0, 0, 0], "raw counts after the app's rollback [the app's write, one inside, one nested, the app's after them]");
    },
  },
  {
    id: "S14g transaction(): one opened inside the app's own transaction is kept by the app's commit, and one that throws there undoes itself alone",
    on: "tx",
    async run(ctx, _client, q) {
      const tags = ["app", "inside", "nested", "undone", "after"].map((n) => newTag(ctx, `S14g-${n}`)) as [string, string, string, string, string];
      const [app, inside, nested, undone, after] = tags;
      await ctx.shape.tx!.commit(async (c) => {
        await call(ctx, q.insert, c, { tag: app, n: 1 });
        await transact(ctx, c, function* (tx) {
          yield tx.run(q.insert, { tag: inside, n: 2 });
          yield tx.transaction(function* (own) {
            yield own.run(q.insert, { tag: nested, n: 3 });
          });
        });
        const own = sentinel();
        const e = await thrownBy(
          () =>
            transact(ctx, c, function* (tx) {
              yield tx.run(q.insert, { tag: undone, n: 4 });
              throw own;
            }),
          "a transaction whose callback throws",
        );
        if (e !== own) throw new Mismatch(`the transaction failed with another error than the callback's own: ${describe(e)}`);
        await call(ctx, q.insert, c, { tag: after, n: 5 });
      });
      const counts: number[] = [];
      for (const tag of tags) counts.push(await ctx.job.count(tag));
      eq(counts, [1, 1, 1, 0, 1], "raw counts after the app's commit [the app's write, one inside, one nested, one that threw, the app's after them]");
    },
  },
  {
    id: "S14f transaction(): one opened inside the app's own transaction, and one nested in it, are undone by the app's rollback with what the app wrote",
    on: "syncTx",
    async run(ctx, db, q) {
      const on = ctx.db(db);
      const [app, inside, after] = [newTag(ctx, "S14f-app"), newTag(ctx, "S14f-inside"), newTag(ctx, "S14f-after")];
      try {
        db.transaction(() => {
          on.run(q.insert, { tag: app, n: 1 });
          on.transaction((tx: any) => tx.run(q.insert, { tag: inside, n: 2 }));
          on.run(q.insert, { tag: after, n: 3 });
          throw sentinel();
        })();
      } catch (e) {
        ignoreSentinel(e);
      }
      eq([await ctx.job.count(app), await ctx.job.count(inside), await ctx.job.count(after)], [0, 0, 0], "raw counts after the app's rollback [the app's write, one inside, the app's after it]");
    },
  },
  {
    id: "S14h try(): of a failing statement inside the app's own transaction gives the error back and leaves that transaction going",
    on: "tx",
    async run(ctx, _client, q) {
      const [before, after] = [newTag(ctx, "S14h-before"), newTag(ctx, "S14h-after")];
      let failed: unknown;
      await ctx.shape.tx!.commit(async (c) => {
        await call(ctx, q.insert, c, { tag: before, n: 1 });
        failed = await callTry(ctx, q.dup, c, { k: "taken" });
        await call(ctx, q.insert, c, { tag: after, n: 2 });
      });
      const seen = expectQueryError(failed, ctx.job, "dup");
      eq([await ctx.job.count(before), await ctx.job.count(after)], [1, 1], "raw counts after the app's commit [before, after]");
      return seen;
    },
  },
  {
    id: "S16a order: statements started beside a nested transaction that fails, and beside a try() that does, are no part of either",
    on: "scoped",
    async: true,
    async run(ctx, scope, q) {
      const tags = ["first", "nested", "beside", "last"].map((n) => newTag(ctx, `S16a-${n}`)) as [string, string, string, string];
      const [first, nested, beside, last] = tags;
      const said = (await scope((client) =>
        transact(ctx, client, function* (tx) {
          return yield Promise.allSettled([
            tx.run(q.insert, { tag: first, n: 1 }),
            tx.transaction(function* (own) {
              yield own.run(q.insert, { tag: nested, n: 2 });
              throw sentinel();
            }),
            tx.run(q.insert, { tag: beside, n: 3 }),
            tx.try(q.dup, { k: "taken" }),
            tx.run(q.insert, { tag: last, n: 4 }),
          ]);
        }),
      )) as PromiseSettledResult<unknown>[];
      eq(said.map((s) => s.status), ["fulfilled", "rejected", "fulfilled", "fulfilled", "fulfilled"], "each call's outcome");
      if (!isSentinel((said[1] as PromiseRejectedResult).reason)) throw new Mismatch(`the nested transaction failed with another error than its callback's: ${describe((said[1] as PromiseRejectedResult).reason)}`);
      expectQueryError((said[3] as PromiseFulfilledResult<unknown>).value, ctx.job, "dup");
      const counts: number[] = [];
      for (const tag of tags) counts.push(await ctx.job.count(tag));
      eq(counts, [1, 0, 1, 1], "raw counts [before the nested one, in it, beside it, beside the try()]");
    },
  },
  {
    id: "S16b order: statements started before and after a transaction that rolls back, on the same client, are no part of it",
    on: "scoped",
    async: true,
    async run(ctx, scope, q) {
      const tags = ["before", "undone", "after"].map((n) => newTag(ctx, `S16b-${n}`)) as [string, string, string];
      const [before, undone, after] = tags;
      const said = await scope((client) =>
        Promise.allSettled([
          call(ctx, q.insert, client, { tag: before, n: 1 }),
          transact(ctx, client, function* (tx) {
            yield tx.run(q.insert, { tag: undone, n: 2 });
            throw sentinel();
          }),
          call(ctx, q.insert, client, { tag: after, n: 3 }),
        ]),
      );
      const [one, two, three] = said as [PromiseSettledResult<unknown>, PromiseSettledResult<unknown>, PromiseSettledResult<unknown>];
      for (const s of [one, three]) if (s.status === "rejected") throw s.reason;
      if (two.status !== "rejected" || !isSentinel(two.reason)) throw new Mismatch(`the transaction did not fail with its callback's own error: ${two.status === "rejected" ? describe(two.reason) : "it resolved"}`);
      const counts: number[] = [];
      for (const tag of tags) counts.push(await ctx.job.count(tag));
      eq(counts, [1, 0, 1], "raw counts [started before, in the transaction, started after]");
    },
  },
  {
    id: "S16c order: a call on db from inside its own transaction is refused on one connection, and on a pool runs apart from it: the rollback never undoes one that succeeded",
    on: "scoped",
    async run(ctx, scope, q) {
      const [inside, outer] = [newTag(ctx, "S16c-inside"), newTag(ctx, "S16c-outer")];
      let refused: unknown;
      await scope(async (client) => {
        const db = ctx.db(client);
        const e = await thrownBy(
          () =>
            transact(ctx, client, function* (tx) {
              yield tx.run(q.insert, { tag: inside, n: 1 });
              try {
                yield answered(ctx, "run()", () => db.run(q.insert, { tag: outer, n: 2 }));
              } catch (e) {
                refused = e;
              }
              throw sentinel();
            }),
          "a transaction whose callback throws",
        );
        if (!isSentinel(e)) throw e;
      });
      if (refused instanceof Violation) throw refused;
      eq([await ctx.job.count(inside), await ctx.job.count(outer)], [0, refused === undefined ? 1 : 0], `raw counts [in the transaction, by db.run() inside it, which ${refused === undefined ? "resolved" : "was refused"}]`);
      if (refused === undefined) {
        if (ctx.kind === "sync" || ctx.shape.inTransaction) throw new Mismatch("a call on the connection its transaction holds was not refused");
        return "it ran on another connection";
      }
      // A pool may refuse it itself, as Slonik's and Drizzle's do, since it would run apart from the transaction.
      if (ctx.kind === "async" && !ctx.shape.inTransaction && refused instanceof Error && /used INSIDE its own transaction|inside a transaction using a foreign connection/.test(refused.message)) return `the driver refused it: ${oneLine(refused.message, 160)}`;
      if (!(refused instanceof TransactionError) || !/made inside a transaction on its own connection/.test(refused.message)) throw new Mismatch(`not reylo's refusal of a call inside its own transaction: ${describe(refused)}`);
      return "refused";
    },
  },
  {
    id: "S16d commit: one the database refuses fails the transaction with its error, keeps nothing, and leaves the client out of it",
    on: "scoped",
    dialects: ["postgres", "sqlite"],
    outermost: true,
    async run(ctx, scope, q) {
      const [undone, after] = [newTag(ctx, "S16d"), newTag(ctx, "S16d-after")];
      const sqlite = ctx.job.dialect === "sqlite";
      let e: unknown;
      let checked = true;
      await scope(async (client) => {
        if (sqlite) await call(ctx, q.foreignKeys, client);
        const work = () =>
          transact(ctx, client, function* (tx) {
            if (sqlite) {
              const row = yield tx.run(q.checksForeignKeys);
              if (row.checked !== 1) return void (checked = false);
            }
            yield tx.run(q.insert, { tag: undone, n: 1 });
            yield tx.run(q.late, { k: sqlite ? "nobody" : "taken" });
          });
        try {
          await work();
        } catch (error) {
          if (error instanceof Violation || error instanceof Mismatch) throw error;
          e = error;
        }
        if (checked) await call(ctx, q.insert, client, { tag: after, n: 2 });
      });
      if (!checked) return "skip: the transaction's connection is another than the one the pragma turned foreign keys on for";
      if (e === undefined) throw new Mismatch("a transaction whose commit the database refuses resolved");
      if (!sqlite) expectDriverError(e, "postgres", "dup");
      else if (!(e instanceof Error) || e instanceof TransactionError || !/foreign key/i.test(e.message)) throw new Mismatch(`not SQLite's refusal of the commit: ${describe(e)}`);
      eq([await ctx.job.count(undone), await ctx.job.count(after)], [0, 1], "raw counts [in the transaction, written after it]");
      return describe(e);
    },
  },
  {
    id: "S16e together: four calls made at once in the app's own transaction, the first of which the database refuses, are all undone by the rollback that follows",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const tags = [1, 2, 3].map((n) => newTag(ctx, `S16e-${n}`));
      const calls: Promise<unknown>[] = [];
      let e: unknown;
      try {
        await ctx.shape.tx!.failing(async (c) => {
          calls.push(call(ctx, q.dup, c, { k: "taken" }), ...tags.map((tag, i) => call(ctx, q.insert, c, { tag, n: i })));
          // The app rolls back as soon as one has failed, whatever the others are doing.
          await Promise.all(calls);
        });
      } catch (error) {
        e = error;
      }
      const said = await Promise.allSettled(calls);
      if (e === undefined) throw new Mismatch("the app's transaction did not fail");
      expectDriverError(e, ctx.job.dialect, "dup");
      eq(await storedOf(ctx, tags), [0, 0, 0], `raw counts after the app's rollback, of calls that ${said.slice(1).map((s) => s.status).join(", ")}`);
      return outcomes(said.slice(1));
    },
  },
  {
    id: "S16f together: four calls made at once in the app's own transaction, beside something of the app's that fails, are all undone by the rollback that follows",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const seen: string[] = [];
      // It fails before any call has answered, and just as the first has.
      for (const when of ["at once", "as the first call answers"] as const) {
        const tags = [1, 2, 3, 4].map((n) => newTag(ctx, `S16f-${n}`));
        const calls: Promise<unknown>[] = [];
        const own = sentinel();
        let e: unknown;
        try {
          await ctx.shape.tx!.failing(async (c) => {
            calls.push(...tags.map((tag, i) => call(ctx, q.insert, c, { tag, n: i })));
            await Promise.all([...calls, (when === "at once" ? Promise.resolve() : calls[0]!).then(() => Promise.reject(own))]);
          });
        } catch (error) {
          e = error;
        }
        const said = await Promise.allSettled(calls);
        if (e === undefined) throw new Mismatch(`the app's transaction did not fail, ${when}`);
        // A driver whose ROLLBACK fails while a call is under way passes on that error instead (PlanetScale's session).
        if (!isSentinel(e)) seen.push(`${when}, the driver's own error: ${describe(e)}`);
        eq(await storedOf(ctx, tags), [0, 0, 0, 0], `raw counts after the app's rollback, ${when}, of calls that ${said.map((s) => s.status).join(", ")}`);
        seen.push(`${when}: ${outcomes(said)}`);
      }
      return seen.join("; ");
    },
  },
  {
    id: "S16g together: the app's BEGIN, two calls and its ROLLBACK, each handed to the driver with none awaited, leave nothing",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const { queued } = ctx.shape.tx!;
      if (!queued) return "skip: the driver's own transaction is begun and ended by its callback";
      const tags = [1, 2].map((n) => newTag(ctx, `S16g-${n}`));
      let said: PromiseSettledResult<unknown>[] = [];
      await queued(async (c) => (said = await Promise.allSettled(tags.map((tag, i) => call(ctx, q.insert, c, { tag, n: i })))));
      eq(await storedOf(ctx, tags), [0, 0], `raw counts after the app's rollback, of calls that ${said.map((s) => s.status).join(", ")}`);
      return outcomes(said);
    },
  },
  {
    id: "S16h not awaited: a transaction() opened inside the app's own, two inserts in it, and the app's rollback at once and as the first insert answers",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const seen: string[] = [];
      for (const when of ["at once", "as its first insert answers"] as const) {
        const tags = [1, 2].map((n) => newTag(ctx, `S16h-${n}`));
        let work: Promise<unknown> = Promise.resolve();
        await ctx.shape.tx!
          .failing(async (c) => {
            let first!: () => void;
            const answered = new Promise<void>((resolve) => (first = resolve));
            work = transact(ctx, c, function* (tx) {
              try {
                yield tx.run(q.insert, { tag: tags[0], n: 1 });
              } finally {
                first();
              }
              yield tx.run(q.insert, { tag: tags[1], n: 2 });
            }).finally(first);
            work.catch(() => {});
            if (when !== "at once") await answered;
            throw sentinel();
          })
          .catch(() => {});
        const [said] = await Promise.allSettled([work]);
        const left = await storedOf(ctx, tags);
        // Whatever came of it, the client is outside any transaction: the app's next one commits.
        const next = newTag(ctx, "S16h-next");
        await ctx.shape.tx!.commit((c) => call(ctx, q.insert, c, { tag: next, n: 3 })).catch((e) => {
          throw new Mismatch(`${when}, the app's next transaction failed: ${describe(e)}`);
        });
        eq(await ctx.job.count(next), 1, `${when}, raw count of the app's next transaction`);
        if (left.some((n) => Number(n) !== 0)) throw new LeftBehind(`${when}, the rollback left ${JSON.stringify(left.map(Number))} of the nested transaction, which ${said!.status}`, "a nested transaction() nobody awaited");
        seen.push(`${when}: ${outcomes([said!])}`);
      }
      return seen.join("; ");
    },
  },
  {
    id: "S16i not awaited: the app's BEGIN, a run(), a try() and its ROLLBACK, each handed to the driver with none awaited, leave nothing",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const { queued } = ctx.shape.tx!;
      if (!queued) return "skip: the driver's own transaction is begun and ended by its callback";
      const tags = [1, 2].map((n) => newTag(ctx, `S16i-${n}`));
      let said: PromiseSettledResult<unknown>[] = [];
      await queued(async (c) => (said = await Promise.allSettled([call(ctx, q.insert, c, { tag: tags[0], n: 1 }), callTry(ctx, q.insert, c, { tag: tags[1], n: 2 })])));
      const left = await storedOf(ctx, tags);
      if (left.some((n) => Number(n) !== 0)) throw new LeftBehind(`the rollback left ${JSON.stringify(left.map(Number))}, of calls that ${said.map((s) => s.status).join(", ")}`);
      return outcomes(said);
    },
  },
  {
    id: "S16k not awaited: in the app's own transaction, a try() that succeeds, one that fails and one that succeeds, made at once beside something of the app's that fails, are all undone by the rollback that follows",
    on: "tx",
    async: true,
    async run(ctx, _client, q) {
      const tags = [1, 2].map((n) => newTag(ctx, `S16k-${n}`));
      let calls: Promise<unknown>[] = [];
      await ctx.shape.tx!
        .failing(async (c) => {
          calls = [callTry(ctx, q.insert, c, { tag: tags[0], n: 1 }), callTry(ctx, q.dup, c, { k: "taken" }), callTry(ctx, q.insert, c, { tag: tags[1], n: 2 })];
          await Promise.all([...calls, Promise.resolve().then(() => Promise.reject(sentinel()))]);
        })
        .catch(() => {});
      const said = await Promise.allSettled(calls);
      const left = await storedOf(ctx, tags);
      // On Postgres the savepoint a failed try() goes back to comes before the next call, and PlanetScale's session takes one statement at a time.
      const oneAtATime = ctx.job.dialect === "postgres" || /planetscale/.test(ctx.job.pkg) ? "several try() calls nobody awaited" : undefined;
      if (left.some((n) => Number(n) !== 0)) throw new LeftBehind(`the rollback left ${JSON.stringify(left.map(Number))}, of calls that ${said.map((s) => s.status).join(", ")}`, oneAtATime);
      return outcomes(said);
    },
  },
  {
    id: "S16j first run: four calls at once of a statement the connection has never run, beside something of the app's that fails, are all undone by the rollback that follows",
    on: "tx",
    async: true,
    async run(ctx, _client) {
      const tags = [1, 2, 3, 4].map((n) => newTag(ctx, `S16j-${n}`));
      const d = ctx.job.dialect;
      const fresh = defineQuery<any, any, any, any>({ dialect: d, ...handWritten(`insert into ${d === "sqlite" ? "" : "driver_matrix."}scratch (tag, n) values (:tag, ${tagCounter})`, d, ["tag"]), cardinality: "none" });
      let calls: Promise<unknown>[] = [];
      await ctx.shape.tx!
        .failing(async (c) => {
          calls = tags.map((tag) => call(ctx, fresh, c, { tag }));
          await Promise.all([...calls, Promise.resolve().then(() => Promise.reject(sentinel()))]);
        })
        .catch(() => {});
      const said = await Promise.allSettled(calls);
      const left = await storedOf(ctx, tags);
      const twoSteps = ctx.job.pkg === "mariadb" && !ctx.job.version.startsWith("2.");
      if (left.some((n) => Number(n) !== 0)) throw new LeftBehind(`the rollback left ${JSON.stringify(left.map(Number))}, of calls that ${said.map((s) => s.status).join(", ")}`, twoSteps ? "mariadb sends a statement's first run in two steps, its own execute() too" : /planetscale/.test(ctx.job.pkg) ? "each statement is an HTTP request, which may land after the rollback's, the driver's own too" : undefined);
      return outcomes(said);
    },
  },
  {
    id: "S15a stream(): every row run() gives, a small page at a time, then another statement on the same one-connection pool",
    on: "stream",
    async run(ctx, client, q) {
      const params = { n: 25, wait: 0 };
      const want = await call(ctx, q.counted, client, params);
      if (want.length !== 25 || typeof want[24].big !== "bigint") throw new Mismatch(`run() gave ${want.length} rows, the last ${oneLine(safeJson(want[24]))}`);
      for (const pageSize of [1, 4, 5, 100, undefined]) {
        const got: unknown[] = [];
        for await (const row of ctx.db(client).stream(q.counted, params, { pageSize })) got.push(row);
        typedEq(got, want, `the rows at pageSize ${pageSize}`);
      }
      await stillWorks(ctx, client, q, "S15a");
    },
  },
  {
    id: "S15b stream(): a break after three rows, then another statement on the same one-connection pool",
    on: "stream",
    async run(ctx, client, q) {
      const got: number[] = [];
      for await (const row of ctx.db(client).stream(q.counted, { n: 1000, wait: 0 }, { pageSize: 2 })) {
        got.push(row.id);
        if (got.length === 3) break;
      }
      eq(got, [1, 2, 3], "the rows before the break");
      await stillWorks(ctx, client, q, "S15b");
    },
  },
  {
    id: "S15c stream(): an abort between two rows and one in the middle of a fetch each end it with the signal's reason, then another statement on the same one-connection pool",
    on: "stream",
    async run(ctx, client, q) {
      for (const [when, n, wait] of [["between two rows", 1000, 0], ["in the middle of a fetch", 60, 1]] as const) {
        const own = sentinel();
        const abort = new AbortController();
        const got: number[] = [];
        const started = Date.now();
        // One row a second, so a fetch of 60 is under way for a minute unless the abort stops it.
        const timer = wait ? setTimeout(() => abort.abort(own), 500) : undefined;
        const e = await thrownBy(async () => {
          for await (const row of ctx.db(client).stream(q.counted, { n, wait }, { pageSize: wait ? 60 : 2, signal: abort.signal })) {
            got.push(row.id);
            if (got.length === 3) abort.abort(own);
          }
        }, `a stream aborted ${when}`);
        clearTimeout(timer);
        if (e !== own) throw new Mismatch(`the stream aborted ${when} failed with another error than the signal's reason: ${describe(e)}`);
        eq(got, wait ? [] : [1, 2, 3], `the rows before the abort ${when}`);
        await stillWorks(ctx, client, q, "S15c");
        const ms = Date.now() - started;
        if (ms > 10000) throw new Mismatch(`the pool's one connection came back ${ms} ms after a stream aborted ${when}, which is no cancel`);
      }
    },
  },
  {
    id: "S10 representation: every value is Reylo's one type for its SQL type, whatever the driver gives by itself",
    on: "client",
    async run(ctx, client, q) {
      const d = ctx.job.dialect;
      typedEq(await call(ctx, q.typed, client), d1Json(ctx) ? { ...TYPED[d], ...D1_JSON } : TYPED[d], "row");
      if (d !== "sqlite") {
        typedEq(await call(ctx, q.typedBig, client), { id: 1, big: TYPED[d].big }, "an int8 past 2^53");
        if (d === "postgres") {
          const row = { id: 1, big: TYPED[d].big };
          // Twice: PGlite names a statement's oids from its earlier runs.
          for (let run = 0; run < 2; run++) typedEq(await call(ctx, q.anonymousRows, client), { s: row, many: [row] }, "a row of no catalog type");
          for (let run = 0; run < 2; run++) typedEq(await call(ctx, q.arrayOfRows, client), { many: [row], none: [] }, "an array of a subquery's rows");
        }
        return;
      }
      // A column declared BIGINT is a BigInt, exact past 2^53 where the driver reads the integer
      // itself (Reylo's own statement on better-sqlite3, node:sqlite, bun:sqlite and Turso's
      // engine); where the driver rounds it first, Reylo's error naming the column (D1's job, or
      // Drizzle's over D1); libSQL's own error at its default intMode.
      const rounds = /^(sqlite3|sqlite|miniflare D1|Bun\.sql)\b|^drizzle-orm \(d1\)/.test(ctx.job.pkg);
      // libSQL's job, or Drizzle's over libSQL.
      const libsql = /^(@libsql\/|drizzle-orm \(libsql\))/.test(ctx.job.pkg);
      try {
        const r = await call(ctx, q.typedWide, client);
        if (rounds || libsql) throw new Mismatch(`expected the BIGINT past 2^53 to be refused, got ${oneLine(safeJson(r))}`);
        typedEq(r, { id: 1, wide: 9007199254740993n }, "a BIGINT past 2^53");
      } catch (e) {
        if (e instanceof Mismatch || e instanceof Violation) throw e;
        const refused = (rounds && e instanceof TypeError && /^Column "wide" is a 64-bit integer, and the driver already rounded its value to 9007199254740992/.test(e.message)) || (libsql && e instanceof RangeError && /cannot be safely represented/.test(e.message));
        if (!refused) throw new Mismatch(`not the BIGINT past 2^53 read exactly or refused as rounded: ${describe(e)}`);
      }
      // An INTEGER past 2^53, which a number cannot hold: Reylo's error naming the column, or libSQL's own at its default intMode.
      try {
        const r = await call(ctx, q.typedBig, client);
        throw new Mismatch(`expected the integer past 2^53 to be refused, got ${oneLine(safeJson(r))}`);
      } catch (e) {
        if (e instanceof Mismatch || e instanceof Violation) throw e;
        if (e instanceof TypeError && /^Column "big" holds/.test(e.message)) return e.message.slice(0, 120);
        if (e instanceof RangeError && /cannot be safely represented/.test(e.message)) return `libSQL's own: ${e.message}`;
        throw new Mismatch(`not the refusal of an integer past 2^53: ${describe(e)}`);
      }
    },
  },
  {
    id: "S10m placement: under `table t` or `select *` each column is read by its name, wherever the table has it now, and a result with none of the statement's columns is refused",
    on: "client",
    async run(ctx, client, q) {
      typedEq(await call(ctx, q.moved, client), { name: "ada", active: true, id: 1 }, "columns in another order");
      const renamed = await call(ctx, q.renamed, client);
      typedEq(renamed, { id: 1, nick: undefined, name: "ada" }, "one column the table no longer has");
      const e = await thrownBy(() => call(ctx, q.replaced, client), "a result with none of the statement's columns");
      if (!(e instanceof Error) || !/none of the statement's columns/.test(e.message)) throw new Mismatch(`not reylo's refusal of the result: ${describe(e)}`);
      return oneLine(e.message, 160);
    },
  },
  {
    id: "S10n floats: a whole float past 2^53 is a number",
    on: "client",
    async run(ctx, client, q) {
      typedEq(await call(ctx, q.wholeFloat, client), { f: 2 ** 60, g: -1e21 }, "row");
    },
  },
  {
    id: "S10j built JSON: SQLite's text of the JSON a statement builds is parsed into the object its type says, other JSON text stays a string",
    on: "client",
    dialects: ["sqlite"],
    async run(ctx, client, q) {
      typedEq(
        await call(ctx, q.builtJson, client),
        { profile: { user: { id: 1, name: "ada" }, scores: [{ id: 1, score: 10 }, { id: 3, score: 30 }], none: [] }, pair: [1, "ada", 10], glued: '{"n":"ada"}', doc: '{"a":[1,2]}' },
        "row",
      );
    },
  },
  {
    id: "S10o inside JSON: each value of the row S10 reads is the same value inside JSON the statement builds",
    on: "client",
    async run(ctx, client, q) {
      const d = ctx.job.dialect;
      const row = (left: readonly string[] = []) => ({ doc: Object.fromEntries(without(INSIDE[d], left).map(([c]) => [c, c === "wide" ? 9007199254740993n : TYPED[d][c]])) });
      // Bun.sql parses Postgres's and MySQL's JSON itself, which rounds the numbers whose digits only the text held: those are refused.
      if (/^Bun\.sql\b/.test(ctx.job.pkg) && d !== "sqlite") {
        const e = await thrownBy(() => call(ctx, q.insideJson, client), "numbers Bun.sql rounded");
        if (!(e instanceof TypeError && /^Column "doc" holds, inside its JSON at \/(big|ubig|amount), .* whose digits were read as a JavaScript number before Reylo could read their text/.test(e.message))) throw new Mismatch(`not the refusal of a rounded number: ${describe(e)}`);
        typedEq(await call(ctx, q.insideParsed, client), row(EXACT), "the row inside JSON");
        return;
      }
      typedEq(await call(ctx, q.insideJson, client), row(), "the row inside JSON");
    },
  },
  {
    id: "S10k non-finite JSON: a float or a numeric that is not finite, which Postgres writes as text inside JSON a statement builds, is the value its column is",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client, q) {
      typedEq(await call(ctx, q.nonFiniteJson, client), { doc: { nan: NaN, inf: "Infinity", neg: -Infinity, xs: [NaN, 2] }, raw: { s: "NaN" } }, "row");
    },
  },
  {
    id: "S11 round trip: the row S10 returns goes back in as the parameters it came from, every column equal",
    on: "client",
    async run(ctx, client, q) {
      const d = ctx.job.dialect;
      // What run returns for each type, which the parameter of that type takes (src/render.ts):
      // a BIGINT's BigInt, a TINYINT(1)'s and a BIT(1)'s boolean on MySQL, a SQLite truth value
      // (bound as 1 or 0), an int8, a numeric's text, a timestamptz's UTC text, parsed JSON, bytes.
      // A Postgres array may come back with NULL elements, which a parameter refuses: it goes back
      // in without them, and with them it is refused before the statement runs.
      const row = (await call(ctx, q.typed, client)) as Record<string, unknown>;
      const strict = (c: string) => (ROUND_TRIP_ARRAYS.has(c) && Array.isArray(row[c]) ? (row[c] as unknown[]).filter((x) => x !== null) : row[c]);
      const params = Object.fromEntries([...Object.keys(ROUND_TRIP[d]).map((c) => [c, strict(c)]), ["id", 1]]);
      // libSQL binds no infinity, and refuses one with its own error: the REAL's infinity goes back in as null.
      const noInfinity = d === "sqlite" && /^(@libsql\/|drizzle-orm \(libsql\))/.test(ctx.job.pkg);
      if (noInfinity) {
        try {
          await call(ctx, q.roundTrip, client, params);
          throw new Mismatch("libSQL took the REAL's infinity as a parameter");
        } catch (e) {
          if (!(e instanceof Error && /Only finite numbers/.test(e.message))) throw e instanceof Mismatch ? e : new Mismatch(`not libSQL's refusal of an infinity: ${describe(e)}`);
        }
        params.inf = null;
      }
      // mariadb 3's execute() and PlanetScale send a -0 parameter as 0, which Reylo leaves to the
      // driver, so the DOUBLE's -0 goes back in as 0. mariadb 2 has no execute(), and Reylo writes
      // its values into the statement, where a -0 keeps its sign, as on mysql2.
      const signless = d === "mysql" && (/^(@planetscale\/database|drizzle-orm \(planetscale-serverless\))$/.test(ctx.job.pkg) || (ctx.job.pkg === "mariadb" && !ctx.job.version.startsWith("2.")));
      eq(await call(ctx, q.roundTrip, client, params), Object.fromEntries(Object.keys(ROUND_TRIP[d]).map((c) => [c, (d1Json(ctx) && c in D1_JSON && D1_JSON[c] === null) || (noInfinity && c === "inf") ? null : !(signless && c === "zero")])), "each column equal to the value it returned");
      const withNulls = Object.keys(ROUND_TRIP[d]).find((c) => ROUND_TRIP_ARRAYS.has(c) && Array.isArray(row[c]) && (row[c] as unknown[]).includes(null));
      if (withNulls) {
        try {
          await call(ctx, q.roundTrip, client, { ...params, [withNulls]: row[withNulls] });
        } catch (e) {
          if (e instanceof TypeError && /elements may not be null/.test(e.message)) return;
          throw new Mismatch(`not the refusal of an array parameter's NULL element: ${describe(e)}`);
        }
        throw new Mismatch(`${withNulls}, an array with a NULL element, went back in as a parameter`);
      }
    },
  },
  {
    id: "S11b round trip: an instant past 9999 and one before 1 go back in",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client, q) {
      // They come back as `+010000-…Z` and `-000001-…Z`, which Postgres refuses as input
      // ("time zone displacement out of range"); Reylo writes them as `10000-…` and `0002-… BC`.
      const far = (await call(ctx, q.farInstants, client)) as Record<string, unknown>;
      eq(far, { far: "+010000-01-01T00:00:00.000000Z", bc: "-000001-01-01T00:00:00.000000Z" }, "the instants past 9999 and before 1");
      eq(await call(ctx, q.farBack, client, far), { far: true, bc: true }, "the same instants passed back");
    },
  },
  {
    id: "S11c round trip: a number JSON has none for, inside JSON a statement builds, goes back in as a JSON parameter as its database's JSON holds it",
    on: "client",
    async run(ctx, client, q) {
      const d = ctx.job.dialect;
      if (d === "postgres") {
        const { doc, raw } = (await call(ctx, q.nonFiniteJson, client)) as { doc: unknown; raw: unknown };
        typedEq(await call(ctx, q.nonFiniteBack, client, { z: { z: -0 }, doc: raw }), { zero: true, doc: true }, "-0 in a json value, and the text S10k reads");
        try {
          await call(ctx, q.nonFiniteBack, client, { z: { z: 0 }, doc });
        } catch (e) {
          if (e instanceof TypeError && /is NaN, which JSON holds no number for/.test(e.message)) return;
          throw new Mismatch(`not the refusal of the NaN: ${describe(e)}`);
        }
        throw new Mismatch("a NaN went in as a JSON parameter");
      } else if (d === "sqlite") {
        const { doc } = (await call(ctx, q.infiniteJson, client)) as { doc: unknown };
        typedEq(doc, { n: -Infinity, r: Infinity }, "the document built");
        // sqlite3 (and the sqlite package over it), Turso's engine, sql.js and SQLite Wasm bind -0 as the INTEGER 0.
        const zeroAsInteger = d1Json(ctx) || /^(sqlite3?|sql\.js|@sqlite\.org\/sqlite-wasm)$|^@tursodatabase\//.test(ctx.job.pkg);
        typedEq(await call(ctx, q.infiniteBack, client, { doc, zx: -0 }), { doc: { n: -Infinity, r: Infinity }, zx: zeroAsInteger ? 0 : -0 }, "the infinities passed back, and -0");
      } else {
        typedEq(await call(ctx, q.zeroBack, client, { doc: { z: -0 } }), { doc: true }, "-0 inside the document");
      }
    },
  },
  {
    id: "S11d round trip into a write: the BIT(8) and BIT(64) S10 returns go back in through an insert and an update, which store their bits, and find the row they are in; so does a BIT(64) past 2^53, which Reylo refuses on mysql2",
    on: "client",
    dialects: ["mysql"],
    async run(ctx, client, q) {
      const { bit8, bit64 } = (await call(ctx, q.typed, client)) as { bit8: unknown; bit64: unknown };
      const tag = newTag(ctx, "S11d");
      await call(ctx, q.bitsInsert, client, { tag, b8: bit8, b64: bit64 });
      typedEq(await call(ctx, q.bitsByTag, client, { tag }), { b8: TYPED.mysql.bit8, b64: TYPED.mysql.bit64 }, "the bits an insert stored");
      eq(await call(ctx, q.bitsFound, client, { tag, b8: bit8, b64: bit64 }), { tag }, "the row they are in");
      const zeros = { b8: Uint8Array.of(0), b64: new Uint8Array(8) };
      await call(ctx, q.bitsUpdate, client, { tag, ...zeros });
      typedEq(await call(ctx, q.bitsByTag, client, { tag }), zeros, "the zeros an update stored");
      // Past 2^53, with its top and bottom bits set: mysql2 would bind it as its digits,
      // which MySQL stores in a BIT as text, so Reylo refuses it there.
      const wide = { b8: bit8, b64: Uint8Array.of(0xff, 0, 0, 0, 0, 0, 0, 1) };
      if (/^(mysql2|drizzle-orm \(mysql2\))$/.test(ctx.job.pkg)) {
        try {
          await call(ctx, q.bitsUpdate, client, { tag, ...wide });
        } catch (e) {
          if (e instanceof TypeError && /Parameter "b64" is a BIT holding 2\^53 or more, which mysql2 binds as its digits/.test(e.message)) return "a BIT(64) past 2^53 refused";
          throw new Mismatch(`not Reylo's refusal of a BIT past 2^53: ${describe(e)}`);
        }
        throw new Mismatch("mysql2 took a BIT past 2^53");
      }
      await call(ctx, q.bitsUpdate, client, { tag, ...wide });
      typedEq(await call(ctx, q.bitsByTag, client, { tag }), { b8: TYPED.mysql.bit8, b64: wide.b64 }, "the bits past 2^53 an update stored");
      eq(await call(ctx, q.bitsFound, client, { tag, ...wide }), { tag }, "the row the bits past 2^53 are in");
    },
  },
  {
    id: "S11e integers: a LIMIT takes a number, and a BIGINT and a BIGINT UNSIGNED find their row past 2^53 after their statement ran with a small number",
    on: "client",
    dialects: ["mysql"],
    async run(ctx, client, q) {
      eq(((await call(ctx, q.limited, client, { n: 2 })) as unknown[]).length, 2, "the rows under LIMIT 2");
      // Each statement first with a number, which a driver may bind as a DOUBLE, then past 2^53.
      eq(await call(ctx, q.bigBy, client, { big: 5 }), [], "the rows of the BIGINT 5");
      eq(await call(ctx, q.bigBy, client, { big: TYPED.mysql.big }), [{ id: 1 }], "the row of the BIGINT past -2^53");
      eq(await call(ctx, q.ubigBy, client, { ubig: 5 }), [], "the rows of the BIGINT UNSIGNED 5");
      eq(await call(ctx, q.ubigBy, client, { ubig: TYPED.mysql.ubig }), [{ id: 1 }], "the row of the BIGINT UNSIGNED 2^64 - 1");
    },
  },
  {
    id: "S12 nested arrays: under allow_nested_arrays, an array of segments, polygons, multiranges, boxes, points, ranges or integers comes back and goes back in at depths 1 to 3",
    on: "client",
    dialects: ["postgres"],
    async run(ctx, client) {
      for (const [name, element, text] of NESTED) {
        for (const depth of [1, 2, 3]) {
          const { read, back } = nestedQuery(name, element, text, depth);
          const { a } = await call(ctx, read, client);
          eq(await call(ctx, back, client, { p: a }), { same: true }, `${name} at depth ${depth}, passed back`);
        }
      }
    },
  },
  {
    id: "S8 20 concurrent queries resolve with the right rows",
    on: "client",
    async run(ctx, client, q) {
      const ids = Array.from({ length: 20 }, (_, i) => (i % 3) + 1);
      const rows = await Promise.all(ids.map((id) => call(ctx, q.one, client, { id })));
      eq(
        rows.map((r: any) => r?.name),
        ids.map((id) => PEOPLE[id - 1]!.name),
        "names in order",
      );
    },
  },
];

/** How many rows of each tag are stored, read through the driver. */
async function storedOf(ctx: Ctx, tags: readonly string[]): Promise<number[]> {
  const counts: number[] = [];
  for (const tag of tags) counts.push(await ctx.job.count(tag));
  return counts;
}

/** What came of calls made together, each refusal named once. */
function outcomes(said: readonly PromiseSettledResult<unknown>[]): string {
  const errors = [...new Set(said.flatMap((s) => (s.status === "rejected" ? [oneLine(s.reason?.message ?? String(s.reason), 90)] : [])))];
  return `${said.filter((s) => s.status === "fulfilled").length} of ${said.length} answered${errors.length ? `, the rest: ${errors.join(" / ")}` : ""}`;
}

/** A statement that writes on the pool the stream had its one connection from, and is committed: the connection came back, out of the stream's read-only transaction. */
async function stillWorks(ctx: Ctx, client: Client, q: ReturnType<typeof queries>, scenario: string): Promise<void> {
  const tag = newTag(ctx, scenario);
  await timeout(call(ctx, q.insert, client, { tag, n: 15 }), 8000, "a statement after the stream, on its one-connection pool,");
  eq(await ctx.job.count(tag), 1, "raw count of a write after the stream");
}

/** Records which of the client's methods reylo calls, by shadowing them with own properties until stop(). */
function spy(client: Client): { stop(): string } {
  const names = ["query", "unsafe", "execute", "all", "prepare", "batch", "transaction", "promise", "result", "exec", "connect", "getConnection", "reserve"];
  const calls: string[] = [];
  const restore: (() => void)[] = [];
  for (const name of names) {
    try {
      const orig = client?.[name];
      if (typeof orig !== "function") continue;
      const own = Object.getOwnPropertyDescriptor(client, name);
      if (own && !own.configurable) continue;
      Object.defineProperty(client, name, {
        configurable: true,
        writable: true,
        value: function (this: unknown, ...rest: unknown[]) {
          calls.push(`${name}()`);
          return orig.apply(this, rest);
        },
      });
      restore.push(() => (own ? Object.defineProperty(client, name, own) : delete client[name]));
    } catch {
      // A native or frozen object: leave it alone.
    }
  }
  return {
    stop() {
      for (const undo of restore) undo();
      const seen = [...new Set(calls)];
      if (seen.length) return seen.join(" then ");
      return typeof client === "function" ? "the client as a function (or a method the harness could not observe)" : "no method the harness could observe";
    },
  };
}

/** Collects promises that run() returned inside a synchronous transaction(fn), where it must return values. */
function promiseTrap() {
  const promises: Promise<unknown>[] = [];
  return {
    check(v: unknown) {
      if (isThenable(v)) promises.push(Promise.resolve(v));
    },
    assertNone() {
      for (const p of promises) p.then(() => {}, () => {});
      if (promises.length) throw new Violation(`run() returned ${promises.length} promise(s) inside transaction(fn); expected values`);
    },
    async settle(): Promise<string[]> {
      const out: string[] = [];
      for (const p of promises) {
        try {
          await p;
          out.push("resolved");
        } catch (e) {
          out.push(`rejected: ${describe(e)}`);
        }
      }
      return out;
    },
  };
}

// ---------------------------------------------------------------------------------------------
// Running a job

const SCENARIO_TIMEOUT = Number(process.env.DM_SCENARIO_TIMEOUT ?? 20000);

function timeout<T>(p: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  return Promise.race([
    p.finally(() => clearTimeout(timer)),
    new Promise<T>((_, reject) => {
      timer = setTimeout(() => reject(new TimedOut(`timed out after ${ms / 1000} s: ${what} never settled`)), ms);
    }),
  ]);
}
class TimedOut extends Error {}

/** Lazily creates a resource once, so a shape whose setup hangs does not take the others with it. */
export function lazy<T>(make: () => Promise<T> | T): () => Promise<T> {
  let p: Promise<T> | undefined;
  return () => (p ??= Promise.resolve().then(make));
}

export type JobMeta = { pkg: string; version: string; target: string; live?: boolean };

/** Reports a job that could not start (the package does not load, the server is unreachable). */
export function notRun(meta: JobMeta, why: string): void {
  emit({ pkg: meta.pkg, version: meta.version, runtime, target: meta.target, shape: "(job)", scenario: "setup", status: "not run", live: meta.live ?? true, error: why });
}

export async function runJob(meta: JobMeta, setup: () => Promise<Job>): Promise<void> {
  process.on("unhandledRejection", (e) => {
    console.error(`unhandled rejection (ignored): ${describe(e)}`);
  });
  // A driver's process warnings (a deprecation, say) are attached to the scenario that raised them.
  const warnings: string[] = [];
  process.on("warning", (w) => {
    warnings.push(`${w.name}: ${oneLine(w.message, 200)}`);
  });
  let job: Job;
  try {
    job = await timeout(setup(), 60000, "setup");
  } catch (e) {
    emit({ pkg: meta.pkg, version: meta.version, runtime, target: meta.target, shape: "(job)", scenario: "setup", status: "fail", live: meta.live ?? true, error: describe(e) });
    finish(1);
    return;
  }
  // The raw count, without reylo, first: a driver that cannot query the server at all (pg 7 on
  // Node 26, say) is reported once, not as a failure of every reylo scenario.
  try {
    await timeout(job.count("dm-preflight"), 20000, "the raw count");
  } catch (e) {
    emit({ pkg: job.pkg, version: job.version, runtime, target: job.target, shape: "(job)", scenario: "preflight", status: "not run", live: meta.live ?? true, error: `the driver cannot run a query without reylo: ${e instanceof TimedOut ? e.message : describe(e)}` });
    try {
      await timeout(Promise.resolve(job.close?.()), 5000, "close");
    } catch {}
    finish(0);
    return;
  }
  const typed = queries(job.dialect);
  for (const shape of job.shapes) {
    const q = shape.untyped ? queries(job.dialect, false) : typed;
    const ctx = await context(job, shape);
    const base = { pkg: job.pkg, version: job.version, runtime, target: job.target, shape: shape.name, adapter: shape.adapter ?? job.adapter, live: shape.live ?? meta.live ?? true };
    if (shape.refused) {
      emit({ ...base, scenario: S9, ...(await checkRefused(ctx, q)) });
      continue;
    }
    let timeouts = 0;
    for (const s of SCENARIOS) {
      if (s.dialects && !s.dialects.includes(job.dialect)) continue;
      if (!!shape.stream !== (s.on === "stream")) continue;
      if ((s.on === "client" || s.on === "scoped" || s.on === "stream") && !shape.scope) continue;
      if (s.on === "tx" && !shape.tx) continue;
      if (s.on === "syncTx" && !shape.syncTx) continue;
      if ((s.async && shape.kind === "sync") || (s.outermost && shape.inTransaction)) continue;
      if (s.on === "scoped" && shape.noTransaction && !s.id.startsWith("S14a ")) continue;
      const reason = shape.skip?.[s.id.split(" ")[0]!] ?? job.skip?.[s.id.split(" ")[0]!];
      if (reason) {
        emit({ ...base, scenario: s.id, status: "skip", detail: reason });
        continue;
      }
      if (timeouts >= 2) {
        emit({ ...base, scenario: s.id, status: "not run", error: "earlier scenarios on this shape timed out" });
        continue;
      }
      warnings.length = 0;
      try {
        let detail: string | void = undefined;
        let done = false;
        const work =
          s.on === "client" || s.on === "stream"
            ? shape.scope!(async (client) => {
                detail = await s.run(ctx, client, q);
                done = true;
              }).catch((e) => {
                if (!done) throw e;
                // A statement that failed inside an open transaction aborts it (Postgres), so the
                // shape's own commit then fails: the driver's semantics, not reylo's.
                if (shape.inTransaction) {
                  detail = [detail, `then the enclosing transaction failed, as the database aborts it after an error: ${describe(e)}`].filter(Boolean).join("; ");
                  return;
                }
                throw new Error(`the scenario passed, then the shape's teardown failed: ${describe(e)}`);
              })
            : (s.on === "scoped" ? scoped(ctx, s, q) : s.run(ctx, s.on === "syncTx" ? shape.syncTx : null, q)).then((d) => {
                detail = d;
              });
        await timeout(work, SCENARIO_TIMEOUT, "the scenario");
        await new Promise((r) => setImmediate(r));
        const d = [detail as string | void, ...warnings.map((w) => `warning: ${w}`)].filter(Boolean).join("; ") || undefined;
        if (typeof d === "string" && d.startsWith("skip: ")) emit({ ...base, scenario: s.id, status: "skip", detail: d.slice(6) });
        else emit({ ...base, scenario: s.id, status: "pass", ...(d ? { detail: d } : {}) });
      } catch (e) {
        await shape.reset?.().catch(() => {});
        if (e instanceof LeftBehind && e.rule) {
          emit({ ...base, scenario: s.id, status: "documented", detail: `${e.rule}: ${e.message}` });
          continue;
        }
        if (e instanceof TimedOut) timeouts++;
        const msg = e instanceof Mismatch || e instanceof TimedOut ? e.message : e instanceof Violation ? `reylo contract: ${e.message}` : describe(e);
        emit({ ...base, scenario: s.id, status: "fail", error: msg, ...(warnings.length ? { detail: warnings.map((w) => `warning: ${w}`).join("; ") } : {}) });
      }
    }
  }
  try {
    await timeout(Promise.resolve(job.close?.()), 10000, "close");
  } catch (e) {
    console.error(`close failed: ${describe(e)}`);
  }
  finish(0);
}

/** A "scoped" scenario, given shape.scope with the result of what ran in it. On a shape whose adapter has no transaction(), S14a alone runs, and holds that reylo(client) has none. */
async function scoped(ctx: Ctx, s: Scenario, q: ReturnType<typeof queries>): Promise<string | void> {
  const open = async <T>(fn: (client: Client) => Promise<T>): Promise<T> => {
    let result: { value: T } | undefined;
    await ctx.shape.scope!(async (client) => {
      result = { value: await fn(client) };
    });
    return result!.value;
  };
  if (ctx.shape.noTransaction) {
    if (await open(async (client) => ctx.db(client).transaction !== undefined)) throw new Violation(`reylo(client) has a transaction() the driver has nothing to run with: ${ctx.shape.noTransaction}`);
    return `not offered: ${ctx.shape.noTransaction}`;
  }
  return await s.run(ctx, open, q);
}

/** A client or a version of a driver reylo does not take: reylo(client) refuses it, or else each statement does, one that writes among them, which must write nothing. */
async function checkRefused(ctx: Ctx, q: ReturnType<typeof queries>): Promise<{ status: Status; error?: string; detail?: string }> {
  const { shape, job } = ctx;
  const refusal = (e: unknown) => e instanceof TypeError && shape.refused!.test(e.message);
  const client = shape.scope ? await captureClient(shape) : null;
  let db: any;
  try {
    db = ctx.reylo(client);
  } catch (e) {
    if (refusal(e)) return { status: "unsupported", detail: `reylo(client) refused it: ${oneLine((e as Error).message, 1000)}` };
    return { status: "fail", error: `not reylo's refusal: ${describe(e)}` };
  }
  const tag = newTag(ctx, "S9");
  let said = "";
  for (const [what, query, params] of [["a read", q.many, undefined], ["a read with a parameter", q.one, { id: 1 }], ["a write", literalInsert(job.dialect, tag, 9), undefined], ["a write with parameters", q.insert, { tag, n: 9 }]] as const) {
    try {
      const rows = await timeout(Promise.resolve(answered(ctx, "run()", () => db.run(query, params))), SCENARIO_TIMEOUT, "run()");
      return { status: "fail", error: `reylo ran ${what} on an unsupported client, which gave ${oneLine(safeJson(rows))}` };
    } catch (e) {
      if (!refusal(e)) return { status: "fail", error: `not reylo's refusal of ${what}: ${e instanceof Violation ? e.message : describe(e)}` };
      const { cause } = e as { cause?: unknown };
      said = `${oneLine((e as Error).message, 1000)}${cause instanceof Error ? ` (cause: ${describe(cause)})` : ""}`;
    }
  }
  const written = await job.count(tag);
  if (Number(written) !== 0) return { status: "fail", error: `reylo refused each statement, and ${written} rows were written` };
  return { status: "unsupported", detail: `reylo refused each statement: ${said}` };
}

/** The client object a shape's scope hands out, for a check that runs outside it. */
function captureClient(shape: Shape): Promise<Client> {
  return new Promise((resolve, reject) => {
    shape.scope!(async (c) => resolve(c)).catch(reject);
  });
}

function finish(code: number): void {
  if (out) appendFileSync(out, JSON.stringify({ done: true }) + "\n");
  // Some drivers keep sockets or workers open; the job is over.
  setTimeout(() => process.exit(code), 50);
}

// ---------------------------------------------------------------------------------------------
// Transaction helpers shared by the drivers

/** BEGIN / COMMIT / ROLLBACK issued by hand on one connection (pg PoolClient, mysql2 and mariadb beginTransaction, node:sqlite exec). */
export function manualTx(opts: {
  open: () => Promise<{ client: Client; release?: () => unknown }>;
  begin: (c: Client) => Promise<unknown> | unknown;
  commit: (c: Client) => Promise<unknown> | unknown;
  rollback: (c: Client) => Promise<unknown> | unknown;
  exec?: (c: Client, sql: string) => Promise<unknown> | unknown;
}): TxOps {
  const inTx = async (body: (c: Client) => Promise<unknown>) => {
    const { client, release } = await opts.open();
    try {
      await opts.begin(client);
      try {
        await body(client);
        await opts.commit(client);
      } catch (e) {
        await Promise.resolve(opts.rollback(client)).catch(() => {});
        throw e;
      }
    } finally {
      await release?.();
    }
  };
  const ops: TxOps = {
    commit: (body) => inTx(body),
    rollback: async (body) => {
      const { client, release } = await opts.open();
      try {
        await opts.begin(client);
        await body(client);
        await opts.rollback(client);
      } finally {
        await release?.();
      }
    },
    failing: (body) => inTx(body),
    queued: async (body) => {
      const { client, release } = await opts.open();
      try {
        await Promise.allSettled([opts.begin(client), body(client), opts.rollback(client)]);
      } finally {
        await release?.();
      }
    },
  };
  if (opts.exec) {
    const exec = opts.exec;
    ops.savepoint = (outer, inner) =>
      inTx(async (c) => {
        await outer(c);
        await exec(c, "SAVEPOINT dm_sp");
        await inner(c);
        await exec(c, "ROLLBACK TO SAVEPOINT dm_sp");
      });
  }
  return ops;
}

/** What libSQL's Client on a file does by itself, with no Reylo code: it opens a second connection beside a transaction, where a write is refused as the file is locked, and after that refusal, or after a commit the database refused, later commits fail with the same error (0.18's once several reads have run at once). */
const LOCKED = "libSQL's Client on a file locks itself out, without reylo too";
export const LIBSQL_FILE: Shape["skip"] = {
  S16b: `${LOCKED}: a write beside an open write transaction is SQLITE_BUSY, and so are later commits`,
  S16c: `${LOCKED}: a write beside an open write transaction is SQLITE_BUSY, and so are later commits`,
  S16d: `${LOCKED}: after a commit the database refused, later commits are SQLITE_BUSY`,
};

/** db.stream()'s shape: each scenario on a pool of one connection of its own, which a stream that kept it would leave without one. */
export function oneConnection(open: () => Promise<{ client: Client; close(): unknown }> | { client: Client; close(): unknown }, adapter?: string): Shape {
  return {
    name: "a pool of one connection",
    kind: "async",
    stream: true,
    ...(adapter && { adapter }),
    scope: async (fn) => {
      const { client, close } = await open();
      try {
        await fn(client);
      } finally {
        await close();
      }
    },
  };
}

/** A driver whose transaction takes a callback and commits when it resolves (postgres.js begin, PGlite transaction, pg-promise tx, PlanetScale transaction). */
export function callbackTx(begin: (fn: (tx: Client) => Promise<unknown>) => Promise<unknown>, savepoint?: (tx: Client, fn: (sp: Client) => Promise<unknown>) => Promise<unknown>): TxOps {
  const ops: TxOps = {
    commit: (body) => begin((tx) => body(tx)),
    rollback: (body) =>
      begin(async (tx) => {
        await body(tx);
        throw sentinel();
      }).catch(ignoreSentinel),
    failing: (body) => begin((tx) => body(tx)),
  };
  if (savepoint) {
    ops.savepoint = (outer, inner) =>
      begin(async (tx) => {
        await outer(tx);
        await savepoint(tx, async (sp) => {
          await inner(sp);
          throw sentinel();
        }).catch(ignoreSentinel);
      });
  }
  return ops;
}

/** A savepoint by hand inside a callback transaction whose API has none (PGlite, PlanetScale, libSQL). */
export function rawSavepoint(exec: (tx: Client, sql: string) => Promise<unknown>) {
  return async (tx: Client, fn: (sp: Client) => Promise<unknown>) => {
    await exec(tx, "SAVEPOINT dm_sp");
    try {
      await fn(tx);
      await exec(tx, "RELEASE SAVEPOINT dm_sp");
    } catch (e) {
      await exec(tx, "ROLLBACK TO SAVEPOINT dm_sp");
      throw e;
    }
  };
}
