// reylo/mysql2: mysql2, from its promise and its callback API.
import { adapt, under } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { mysql2 } from "../drivers-mysql.ts";
import { mysql2Kind } from "../mysql-kind.ts";

/** A `mysql2` pool or connection, from `mysql2/promise` or `mysql2`. */
export type Client = { execute(...args: any[]): unknown; query(...args: any[]): unknown; format(sql: string, values?: any): string };

/** Reylo on a `mysql2` pool or connection. */
export interface Reylo extends AsyncTransaction<"mysql"> {}
export type Transaction = AsyncTransaction<"mysql">;

/**
 * Runs queries on a `mysql2` pool or connection:
 *
 * ```ts
 * const db = reylo(createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client>): Reylo => adapt(mysql2Kind(mysql2), under(client));
