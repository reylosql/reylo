// reylo/adapters/drizzle: Drizzle's own Postgres driver, `drizzle-orm/postgres`. A Drizzle database
// over another driver goes to that driver's adapter.
import { adapt, under, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { drizzlePostgres as driver, isDrizzle } from "../drivers-postgres.ts";
import { beginOrNest, postgres } from "../postgres-kind.ts";

/** A Pool or a Connection of Drizzle's own Postgres driver. */
export type Client = { query(text: string, values?: any[], options?: any): PromiseLike<unknown>; begin(...args: any[]): Promise<any> };

/** The driver's own transaction, which inside another one is a savepoint. A connection knows whether it is in one. */
const around: Around = (c, f, gone, trying) => (!trying ? c.begin(f) : c.inTransaction ? beginOrNest((sql) => c.query(sql), () => f(c), gone, trying) : f(c));
const kind: Kind = { ...postgres, driver, pipelines: true, pool: (c) => isDrizzle(c, "Pool"), within: (c) => c.inTransaction, begin: around, nest: around };

/** Reylo on Drizzle's own Postgres driver. */
export interface Reylo extends AsyncTransaction<"postgres"> {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a database of Drizzle's own Postgres driver, or on its Pool:
 *
 * ```ts
 * const db = reylo(drizzle(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "postgres">): Reylo => adapt(kind, under(client));
