// reylo/postgres: postgres.js.
import { adapt, under, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { postgresJs as driver } from "../drivers-postgres.ts";
import { beginOrNest, postgres } from "../postgres-kind.ts";
import type { Streams } from "../stream.ts";
import { streamPostgresJs } from "../stream-postgres.ts";

/** The client postgres.js's `postgres()` returns, or a transaction's, a savepoint's or a reserved connection's. */
export type Client = { unsafe(text: string, params?: any[]): PromiseLike<unknown[]>; typed: unknown };

/** postgres.js's own transaction, or its savepoint inside one. A reserved connection has neither. */
const around: Around = (c, f, gone) => {
  const own = c.savepoint ?? c.begin;
  return own ? own.call(c, f) : beginOrNest((sql) => c.unsafe(sql), () => f(c), gone);
};
const kind: Kind = { ...postgres, driver, pool: (c) => typeof c.end === "function" && typeof c.savepoint !== "function", begin: around, nest: around };

/** Reylo on a postgres.js client. */
export interface Reylo extends AsyncTransaction<"postgres">, Streams {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a postgres.js client:
 *
 * ```ts
 * const db = reylo(postgres());
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "postgres">): Reylo {
  const c = under(client);
  return { ...adapt(kind, c), stream: streamPostgresJs(c) };
}
