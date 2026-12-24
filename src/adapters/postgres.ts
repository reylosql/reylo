// reylo/adapters/postgres: postgres.js.
import { adapt, under } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { postgresJsKind } from "../postgres-js-kind.ts";
import type { Streams } from "../stream.ts";
import { streamPostgresJs } from "../stream-postgres.ts";

/** The client postgres.js's `postgres()` returns, or a transaction's, a savepoint's or a reserved connection's. */
export type Client = { unsafe(text: string, params?: any[]): PromiseLike<unknown[]>; typed: unknown };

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
  return { ...adapt(postgresJsKind(), c), stream: streamPostgresJs(c) };
}
