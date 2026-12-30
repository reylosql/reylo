// Postgres's readers and writers of its rarer types: row values, ranges, the geometric types, an
// hstore, a money, a pgvector vector, and an array of whole arrays. Each is its own export, so that
// a module imports the ones its statement uses.
import { EFFECT_SQL, type EffectSql } from "./definition.ts";
import type { EngineType } from "./engine-type.ts";
import { fieldDecoders, learn, liveKindsOf } from "./postgres-live.ts";
import { arrayWriter } from "./postgres-values.ts";
import { rowBy, type Live, type Read, type Statement, type Write } from "./statement.ts";
import { describe, elementKind, hstoreText, isRowKind, ParameterError, postgresLiteral, textDecoder, vectorText, withinDimensions, type Kind } from "./values.ts";
import { refuse } from "./writers.ts";

/** A column of a rarer type, by its kind (src/values.ts). `nested` says the project lets an array hold any number of dimensions. */
export const kindReader = (kind: Kind, delim?: string, exact?: boolean, nested = false): Read => {
  // The digits in a document a driver parsed itself are no longer the server's.
  const decoders: ReturnType<typeof textDecoder>[] = [];
  return (x: string, column, parsed) => withinDimensions((decoders[+!!parsed] ??= textDecoder(kind, delim, exact && !parsed))(x), kind, column, undefined, nested);
};

/** The readers of a statement with a row value among its columns, whose fields are in the order the live database declares them. `wrap` holds what a column puts around its own reader (a codec), and `exact` whether that reads the texts of its documents' numbers. */
export const liveRows = (columns: readonly (readonly [name: string, kind: Kind, delim?: string])[], nested?: boolean, wrap: readonly (((read: Read) => Read) | undefined)[] = [], exact: readonly (boolean | undefined)[] = []): Live => async (q, key, fields, load) => {
  const oid = new Map(fields.map((f) => [f.name, f.oid]));
  const kinds = await liveKindsOf(columns.map(([, kind]) => kind), key, load, columns.map(([name]) => oid.get(name)));
  return {
    row: q.row!,
    read: columns.map(([, kind, delim], i) => {
      if (!isRowKind(elementKind(kind))) return q.read?.[i];
      const read = kindReader(kinds[i]!, delim, exact[i], nested);
      return wrap[i] ? wrap[i](read) : read;
    }),
  };
};

/** The readers of a query defined by hand without its columns, by the types of its result. */
export const liveColumns: Live = async (q, key, fields, load) => ({ row: rowBy(q, fields.map((f) => f.name)), read: (await fieldDecoders(fields, [], key, load, learn)) as Read[] });

/** A pgvector `vector` or `halfvec`, `type`, from its floats. */
export const vectorWriter = (type: string): Write => (v, name) => {
  if (!Array.isArray(v)) return v;
  if (!v.length) refuse(name, `is a pgvector ${type}, which has one dimension at least; got an empty array.`);
  v.forEach((e, i) => typeof e === "number" && Number.isFinite(e) || refuse(name, `is a pgvector ${type}, an array of finite numbers, and the element at [${i}] is ${typeof e === "string" ? JSON.stringify(e) : typeof e === "number" ? e : typeof e}.`));
  return vectorText(v);
};

/** An hstore from its object. */
export const writeHstore: Write = (v, name) => (typeof v === "object" ? hstoreText(v, (why) => refuse(name, why)) : v);

/** A money's decimal text. Postgres rounds one past the cents it holds without an error. */
export const writeMoney: Write = (v, name) => (typeof v === "string" && /^-?\d+(?:\.\d{1,2}0*)?$/.test(v) ? v : refuse(name, `is a Postgres money, which holds cents: pass its decimal text, with two digits after the point at most (1234.56); got ${describe(v)}.`));

/** The client a statement is bound for, by which what its database said is kept: Effect's is wrapped anew for each run, and names the one it stands for. */
export const clientOf = (client: object): object => {
  const effect = (client as Partial<EffectSql>)[EFFECT_SQL];
  return effect?.dialect === "postgres" ? effect.key : client;
};

/** A value of a row type, a range or a geometric type, as Postgres's literal of it. */
export const literalWriter = (type: EngineType): Write => (v, name) => postgresLiteral(type, v, (why) => refuse(name, `is ${why}`));

/** An array of whole arrays, of `element` (a domain over an array type), each one's own literal. */
export const wholeArrayWriter = (element: EngineType, delim?: string): Write => arrayWriter((v, name) => postgresLiteral(element, v, (why) => refuse(name, `is an array of arrays, each element ${why}`)), delim, "json");

const moneyLocales = /* @__PURE__ */ new WeakSet<object>();
/** The check that a session writes a money in the C locale's form, before a statement with a money parameter runs: once per client. */
export const moneyCheck = (name: string): NonNullable<Statement["before"]> => (ask, client) => {
  const key = clientOf(client);
  // On a cache hit even awaiting an already settled promise would let the app roll back first.
  if (!moneyLocales.has(key)) return checkMoney(ask, key, name);
};

async function checkMoney(ask: (sql: string) => Promise<unknown>, key: object, name: string): Promise<void> {
  let written: unknown;
  try {
    written = await ask("select 1234.50::numeric::money::text as m");
  } catch {
    // The statement itself meets whatever stopped this one, and reports it.
    return;
  }
  if (written !== "$1,234.50") throw new ParameterError(`Parameter "${name}" is a Postgres money, which Postgres reads in the session's lc_monetary, and this session writes 1234.50 as ${JSON.stringify(written)}, not the C locale's "$1,234.50", so it could store the parameter as another amount. Set lc_monetary = 'C' on the session, the role or the database, or cast the parameter to numeric in the statement (:${name}::numeric).`);
  moneyLocales.add(key);
}
