// reylo/adapters/slonik: Slonik's pool, connections and transactions.
import { adapt, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { slonik as driver, slonikToken } from "../drivers-postgres.ts";
import type { AnyClient } from "../definition.ts";
import { beginOrNest, postgres } from "../postgres-kind.ts";

/** A Slonik pool, connection or transaction. */
export type Client = { maybeOneFirst(...args: any[]): unknown; anyFirst(...args: any[]): unknown; transaction(...args: any[]): Promise<any> };

const pool = (c: AnyClient) => typeof c.end === "function";
/** Slonik's own transaction, which inside another of its own is a savepoint, without its retries: it would run the callback again after a serialization failure. A connection may be in one the app opened itself. */
const around: Around = (c, f, gone, trying) => (pool(c) || c.transactionId ? c.transaction(f, 0) : beginOrNest((sql) => c.query(slonikToken(c, sql)), () => f(c), gone, trying, () => c.transaction(f, 0)));
const kind: Kind = { ...postgres, driver, pool, within: (c) => !!c.transactionId, begin: around, nest: around };

/** Reylo on a Slonik pool. */
export interface Reylo extends AsyncTransaction<"postgres"> {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a Slonik pool:
 *
 * ```ts
 * const db = reylo(await createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
