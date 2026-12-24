// reylo/adapters/planetscale: @planetscale/database, which runs each query as an HTTP request.
import { adapt, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import type { AnyClient } from "../definition.ts";
import { planetscale as driver } from "../drivers-mysql.ts";
import { mysql } from "../mysql-kind.ts";

/** A `@planetscale/database` 1.x Client, Connection or transaction: 2.0 binds no parameters. */
export type Client = { execute(query: string, args: unknown[], options?: any): Promise<{ rows: unknown[]; statement: string }>; batch?: never };

const own = mysql((c, sql) => c.execute(sql));
/** Whether a connection's session, or the one a transaction is on, is in a transaction. */
const within = (c: AnyClient): boolean => !!(c.conn ?? c).session?.vitessSession?.inTransaction;
/** Its own transaction runs on a session of its own, so a connection in one the app opened itself gets a savepoint. Each answer holds the session the next statement goes with, so two at once would lose one's. */
const kind: Kind = { ...own, driver, serial: () => true, within, pool: (c) => typeof c.connection === "function", begin: (c, f, gone) => (typeof c.transaction === "function" && !within(c) ? c.transaction(f) : own.nest(c, f, gone)) };

/** Reylo on a `@planetscale/database` client. */
export interface Reylo extends AsyncTransaction<"mysql"> {}
export type Transaction = AsyncTransaction<"mysql">;

/**
 * Runs queries on a `@planetscale/database` client:
 *
 * ```ts
 * const db = reylo(new Client({ url: env.DATABASE_URL }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "mysql">): Reylo => adapt(kind, under(client));
