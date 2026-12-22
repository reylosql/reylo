// reylo/planetscale: @planetscale/database, which runs each query as an HTTP request.
import { adapt, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { planetscale as driver } from "../drivers-mysql.ts";
import { mysql } from "../mysql-kind.ts";

/** A `@planetscale/database` 1.x Client, Connection or transaction: 2.0 binds no parameters. */
export type Client = { execute(query: string, args: unknown[], options?: any): Promise<{ rows: unknown[]; statement: string }>; batch?: never };

const own = mysql(async (c, sql) => Object.values((await c.execute(sql)).rows?.[0] ?? {})[0]);
/** Its own transaction runs on a session of its own, so a connection in one the app opened itself, which its session says, gets a savepoint. */
const kind: Kind = { ...own, driver, pool: (c) => typeof c.connection === "function", begin: (c, f, gone) => (typeof c.transaction === "function" && !c.session?.vitessSession?.inTransaction ? c.transaction(f) : own.nest(c, f, gone)) };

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
