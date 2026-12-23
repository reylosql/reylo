// Statements run on a client of any driver, by the adapter that takes it: an app imports the one for
// its driver, and a test that holds many drivers to one behavior looks it up here. A statement may be
// written as a definition with Reylo's placeholders and no `text`, which the engine's lexer compiles
// first, as a build step does (`handWritten`).
import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { defineQuery } from "../src/index.ts";
import type { AsyncTransaction, SyncTransaction } from "../src/adapter-types.ts";
import type { Dialect, QueryDefinition } from "../src/definition.ts";
import type { Query } from "../src/query.ts";
import { MODULE } from "../src/query-internals.ts";
import { DRIVERS, handWritten } from "./helpers.ts";

/** A definition as a test writes it. */
export type QueryModule<D extends Dialect = Dialect> = QueryDefinition<D>;

/** Each database's adapters, by subpath, the ones whose clients another would take first. */
const ADAPTERS: { readonly [D in Dialect]: readonly string[] } = {
  postgres: ["knex", "bun-sql", "slonik", "pg-promise", "drizzle", "pglite", "postgres", "neon", "pg"],
  mysql: ["knex", "bun-sql", "mariadb", "mysql2", "planetscale"],
  sqlite: ["knex", "bun-sql", "durable-objects", "sqlite-wasm", "sql.js", "libsql", "sqlite", "turso", "sqlite3", "d1", "better-sqlite3"],
  clickhouse: ["clickhouse"],
  sqlserver: ["mssql"],
};
const loaded = new Map<string, (client: any) => any>();
for (const name of new Set([...Object.values(ADAPTERS).flat(), "mysql2-hyperdrive", "mariadb-hyperdrive"])) {
  // mssql's imports the package, which lab/drivers holds.
  if (name === "mssql") {
    if (!existsSync(join(DRIVERS, "mssql"))) continue;
    registerHooks({ resolve: (specifier, context, next) => next(specifier, specifier === "mssql" ? { ...context, parentURL: pathToFileURL(join(DRIVERS, "..", "package.json")).href } : context) });
  }
  loaded.set(name, (await import(`../src/adapters/${name}.ts`)).reylo);
}

const chosen = new WeakMap<object, string>();
/** `client`, whose statements run through the adapter `name` from here on: one the client alone does not choose, as Hyperdrive's. */
export function through<T extends object>(client: T, name: string): T {
  chosen.set(client, name);
  return client;
}

/** The adapter that takes `client` for a statement of `dialect`, or of any where it is left out; the last one's refusal where none does. */
export function reyloFor(client: any, dialect?: Dialect): any {
  const own = client && chosen.get(client);
  if (own) return loaded.get(own)!(client);
  let refused: unknown;
  for (const name of dialect ? ADAPTERS[dialect] : Object.values(ADAPTERS).flat()) {
    try {
      return loaded.get(name)!(client);
    } catch (error) {
      refused = error;
    }
  }
  throw refused;
}

/** Any other type than `any`, which a module a test wrote and imported has, is no `IsAny`. */
type IsAny<Q> = 0 extends 1 & Q ? Q : never;
/** An adapter's methods, whose result is `any` for a query that is. */
type On = Omit<AsyncTransaction<Dialect>, "run" | "try"> & { run<Q>(query: IsAny<Q>, ...args: any[]): any; try<Q>(query: IsAny<Q>, ...args: any[]): any } & Pick<AsyncTransaction<Dialect>, "run" | "try">;
/** `run()` and `try()` on the adapter that takes `client`. */
export const on = (client: unknown): On =>
  ({
    run: (query: AnyQuery, ...args: unknown[]) => reyloFor(client, query.dialect).run(query, ...args),
    try: (query: AnyQuery, ...args: unknown[]) => reyloFor(client, query.dialect).try(query, ...args),
    transaction: (f: never) => reyloFor(client).transaction(f),
  }) as never;

/** `on()` for a SQLite driver that answers at once, whose calls return no promise. */
export const onSync = on as unknown as (client: unknown) => SyncTransaction<"sqlite">;

const defined = new WeakMap<object, AnyQuery>();
/** A definition as a query, one for each a test wrote, so that what the run time keeps by statement it keeps as for an app's. */
export function defineTest<D extends Dialect>(q: QueryModule<D>): Query<any, any, any, D> {
  let query = defined.get(q);
  if (!query) {
    const compiled = q.text && q.order ? {} : handWritten(q.sql, q.dialect, q.params);
    defined.set(q, (query = defineQuery({ ...q, ...compiled } as never)));
  }
  return query as never;
}

/** A query of whatever parameters and rows, with the members a query has, where `any` would let a test call one it lost. */
export type AnyQuery = Query<any, any, any, any, any>;
/** The query of a module a build step wrote to `file`. */
export const imported = async (file: string): Promise<AnyQuery> => (await import(pathToFileURL(file).href)).default;

/** The rows of a statement: its result with no cardinality held to. */
export const execute = (client: unknown, q: QueryModule, params?: Record<string, unknown>): any => on(client).run(defineTest(q), params);
export const executeSync = execute;
export { MODULE };
