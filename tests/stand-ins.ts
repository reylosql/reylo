// Stand-ins for the clients Reylo runs on, each with what tells its driver's apart (each driver's
// own check in src/drivers-*.ts): a test's handler gets the statement and its values, and answers
// with rows as objects, which the stand-in hands over as the driver does in the mode Reylo asks for,
// each value by its place. A client with none of that is refused before it runs anything.

type Answer = { rows: unknown[]; rowCount?: number };
type Types = { getTypeParser(oid: number, format?: string): (text: string) => unknown };

/** The type a Postgres server names for a JavaScript value a test answers with, none for a text's, which may be any type's, and the value's text. */
const wire = (v: unknown): [oid: number, text: string | null] =>
  v === null || v === undefined ? [0, null] : typeof v === "string" ? [0, v] : typeof v === "boolean" ? [16, v ? "t" : "f"] : typeof v === "bigint" ? [20, String(v)] : typeof v === "number" ? [Number.isInteger(v) ? 23 : 701, String(v)] : [114, JSON.stringify(v)];

/** Rows of objects as pg hands them over in its array mode, each value through the parser the query names for its type. */
function arrays({ rows, ...rest }: Answer, types: Types) {
  const names = Object.keys((rows[0] ?? {}) as object);
  const oids = names.map((name) => wire((rows.find((row) => (row as Record<string, unknown>)[name] !== null) as Record<string, unknown> | undefined)?.[name])[0]);
  const parsers = oids.map((oid) => types.getTypeParser(oid, "text"));
  return {
    ...rest,
    rows: rows.map((row) => names.map((name, i) => ((text) => (text === null ? null : parsers[i]!(text)))(wire((row as Record<string, unknown>)[name])[1]))),
    fields: names.map((name, i) => ({ name, dataTypeID: oids[i]! })),
  };
}

/** The answer of a Postgres whose type `public.<name>` has `fields`, in that order, where `text` asks how it orders a row value's (src/row-order.ts). */
export const rowType = (text: string, name: string, fields: readonly string[]): Answer | undefined =>
  text.startsWith("with recursive t(oid)") ? { rows: [{ types: JSON.stringify([[16384, name, "public", 0, fields.map((field) => [field, 25])]]) }] } : undefined;

/**
 * pg's Pool, told by its connect() and its Client: `query` gets each statement's text and values,
 * and answers `{ rows }`, whose values go out as pg's do in the mode the query asks for.
 */
export function pgPool<R>(query: (text: string, values: unknown[]) => R) {
  return {
    Client: class {},
    connect: (): Promise<never> => Promise.reject(new Error("a stand-in pool hands out no client")),
    query: async (config: string | { text: string; values?: unknown[]; rowMode?: string; types?: Types }, values?: unknown[]): Promise<any> => {
      const answered = await (typeof config === "string" ? query(config, values ?? []) : query(config.text, config.values ?? []));
      return typeof config === "object" && config.rowMode === "array" ? arrays(answered as Answer, config.types!) : answered;
    },
  };
}

/** pg-promise's database: `query` gets each `{ text, values }`, which binds, and answers with the rows. */
export const pgPromise = (query: (config: { text: string; values?: unknown[]; types: Types }) => unknown[]) => ({
  manyOrNone: async () => [],
  result: async (config: { text: string; values?: unknown[]; types: Types }) => arrays({ rows: query(config) }, config.types),
});

/** Bun.sql over the database `adapter` names, told by its commitDistributed(): `unsafe` gets the statement and its values, and answers with the rows, as objects or by place. */
export const bunSql = (adapter: "postgres" | "mysql" | "sqlite", unsafe: (text: string, values?: unknown[]) => unknown[], options: object = {}) => ({
  unsafe: (...args: [text: string, values?: unknown[]]) => {
    const rows = (async () => unsafe(...args))();
    return Object.assign(rows, { values: async () => (await rows).map((row) => Object.values(row as object)) });
  },
  commitDistributed: async () => {},
  options: { adapter, ...options },
});

/** mysql2's pool: `execute` gets the statement and its values, and answers with the rows. */
export const mysql2Pool = (execute: (text: string, values: unknown[], config: Record<string, unknown>) => unknown) => ({
  query: async (): Promise<[unknown[], unknown[]]> => [[], []],
  execute: async (config: { sql: string } & Record<string, unknown>, values: unknown[]): Promise<[unknown, unknown[]]> => mysqlRows(await execute(config.sql, values, config)),
});

/** Rows of objects as mysql2 hands them over with rowsAsArray, and their columns; a write's counts as they are. */
export function mysqlRows(rows: unknown): [rows: unknown, fields: { name: string; columnType: number; decimals: number }[]] {
  if (!Array.isArray(rows)) return [rows, []];
  const names = Object.keys((rows[0] ?? {}) as object);
  return [rows.map((row) => names.map((name) => (typeof row[name] === "bigint" ? String(row[name]) : row[name]))), names.map((name) => ({ name, columnType: typeof rows[0][name] === "bigint" ? 8 : typeof rows[0][name] === "number" ? 3 : 253, decimals: 0 }))];
}

/** A value postgres.js's typed() declares the type of. */
class Typed {
  readonly value: unknown;
  readonly type: number;
  constructor(value: unknown, type: number) {
    this.value = value;
    this.type = type;
  }
}

/** A row as postgres.js's raw() hands it over: the server's text under each column's name. */
export type TextRow = Record<string, string | null>;

/**
 * postgres.js's sql, told by its typed() beside its unsafe(): `unsafe` gets the statement, each
 * value's text, which Reylo declares unknown (705) so that postgres.js converts none, or the value
 * itself where a query defined by hand gives it no type, and the options, and returns the rows, which come back through the query's raw() as postgres.js gives
 * them, each column of the type `oids` names (text where it names none).
 */
export function postgresJsSql(unsafe: (text: string, values: unknown[], options?: object) => TextRow[] | void | Promise<TextRow[] | void>, oids: Record<string, number> = {}) {
  return {
    typed: (value: unknown, type: number) => new Typed(value, type),
    unsafe: (text: string, values: unknown[] = [], options?: object) => {
      const raw = async () => {
        const texts = values.map((v) => {
          if (!(v instanceof Typed)) return v;
          if (v.type !== 705) throw new Error(`a parameter went to postgres.js as type ${v.type}`);
          return v.value;
        });
        const rows = (await unsafe(text, texts, options)) ?? [];
        const names = Object.keys(rows[0] ?? {});
        return Object.assign(rows.map((r) => names.map((n) => (r[n] == null ? null : Buffer.from(r[n])))), { columns: names.map((name) => ({ name, type: oids[name] ?? 25 })) });
      };
      return Object.assign(Promise.resolve<unknown[]>([]), { raw });
    },
  };
}

type NeonOptions = { arrayMode?: boolean; fullResults?: boolean; types?: Types };
/**
 * Neon's neon(), a function with transaction(): from 1.0 the statement goes to its query(), and
 * before (`old`) to the function itself. `ask` gets the statement and its values, and answers with
 * the rows.
 */
export function neonSql<M extends object = {}>(ask: (text: string, values: unknown[]) => unknown[] | Promise<unknown[]>, members?: M, old = false) {
  const query = async (text: string, values: unknown[] = [], options: NeonOptions = {}): Promise<any> => {
    const rows = await ask(text, values);
    return options.arrayMode && options.fullResults ? arrays({ rows }, options.types!) : rows;
  };
  const call = old ? query : () => Promise.reject(new Error("neon() takes a template from 1.0"));
  return Object.assign(call as typeof query, { transaction: async (): Promise<unknown[]> => [] }, old ? {} : { query }, members);
}

/** The protocol's number for each type a mariadb result names. */
const MARIADB_TYPES: Record<string, number> = { LONG: 3, TIMESTAMP: 7, LONGLONG: 8, TIME: 11, DATETIME: 12, VAR_STRING: 253 };
/** Rows by place as mariadb hands them over with rowsAsArray, each column of a type and a scale. */
export const mariadbRows = (rows: object[], columns = Object.keys(rows[0] ?? {}).map((name) => ({ name, type: "VAR_STRING", scale: 0 }))) =>
  Object.assign(rows.map((row): unknown[] => Object.values(row)), { meta: columns.map(({ name, type, scale }) => ({ name: () => name, type, columnType: MARIADB_TYPES[type], scale })) });
/** A mariadb answer: rows as it hands them over, and a write's counts as they are. */
const mariadbAnswer = (rows: unknown) => (Array.isArray(rows) ? mariadbRows(rows) : rows);
/** A mariadb pool, told by its batch(): `execute` gets each statement and its values, and answers with the rows or an error. Without it, one of mariadb 2, which has query() alone. */
export const mariadbPool = (execute: ((text: string, values: unknown[]) => unknown) | undefined, query: (text: string, values?: unknown[]) => unknown = () => []) => ({
  batch: async () => ({}),
  query: async (options: { sql: string }, values?: unknown[]) => mariadbAnswer(await query(options.sql, values)),
  ...(execute && { execute: async (options: { sql: string }, values: unknown[]) => mariadbAnswer(await execute(options.sql, values)) }),
});
