// reylo/adapters/pg-promise: pg-promise's database, tasks and transactions.
import { adapt, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { pgPromise as driver } from "../drivers-postgres.ts";
import { beginOrNest, postgres } from "../postgres-kind.ts";

/** A pg-promise database, task or transaction. */
export type Client = { manyOrNone(query: any, values?: any): Promise<any[]>; tx(...args: any[]): Promise<any> };

/** pg-promise's own transaction, which inside another of its own is a savepoint. A task holds a connection, which the app may have opened one on itself. */
const around: Around = (c, f, gone, trying) => (c.$pool !== undefined || c.ctx?.inTransaction ? c.tx(f) : beginOrNest((sql) => c.result(sql), () => f(c), gone, trying, () => c.tx(f)));
const kind: Kind = { ...postgres, driver, pool: (c) => c.$pool !== undefined, within: (c) => !!c.ctx?.inTransaction, begin: around, nest: around };

/** Reylo on a pg-promise database. */
export interface Reylo extends AsyncTransaction<"postgres"> {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a pg-promise database:
 *
 * ```ts
 * const db = reylo(pgp(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
