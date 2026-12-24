// reylo/adapters/d1: Cloudflare D1.
import { adapt, batched, under, type Kind } from "../adapter.ts";
import type { Batches, Drizzle, Runner } from "../adapter-types.ts";
import { d1 as driver, d1Batch } from "../drivers-sqlite.ts";
import { readSqliteError as readError } from "../query-error.ts";

/** A D1 database, or a session of one. */
export type Client = { prepare(query: string): { bind(...values: any[]): { all(): Promise<{ results: unknown[] }> } }; batch(statements: any[]): Promise<unknown[]> };

const kind: Kind = { driver, readError };

/** Reylo on a D1 database. D1 has no transaction but its batch. */
export interface Reylo extends Runner<"sqlite">, Batches<"sqlite"> {}

/**
 * Runs queries on a D1 database:
 *
 * ```ts
 * const db = reylo(env.DB);
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "sqlite">): Reylo {
  const c = under(client);
  return adapt(kind, c, (queries) => batched(driver, c, d1Batch(c), queries));
}
