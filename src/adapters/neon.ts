// reylo/adapters/neon: Neon's neon() function, which runs each query as an HTTP request.
import { adapt, batched, under, type Kind } from "../adapter.ts";
import type { Batches, Drizzle, Runner } from "../adapter-types.ts";
import { neon as driver, neonBatch } from "../drivers-postgres.ts";
import { postgres } from "../postgres-kind.ts";

/** The function Neon's `neon()` returns. */
export type Client = ((...args: any[]) => unknown) & { transaction(queries: any[], options?: any): Promise<unknown[]> };

const kind: Kind = { ...postgres, driver };

/** Reylo on Neon's `neon()` function. A transaction needs a connection, which Neon's Pool has: it goes to `reylo/adapters/pg`. */
export interface Reylo extends Runner<"postgres">, Batches<"postgres"> {}

/**
 * Runs queries on Neon's `neon()` function:
 *
 * ```ts
 * const db = reylo(neon(env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "postgres">): Reylo {
  const c = under(client);
  return adapt(kind, c, (queries) => batched(driver, c, neonBatch(c), queries));
}
