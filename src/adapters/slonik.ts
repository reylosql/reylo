// reylo/slonik: Slonik's pool, connections and transactions.
import { adapt, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { slonik as driver } from "../drivers-postgres.ts";
import { postgres } from "../postgres-kind.ts";

/** A Slonik pool, connection or transaction. */
export type Client = { maybeOneFirst(...args: any[]): unknown; anyFirst(...args: any[]): unknown; transaction(...args: any[]): Promise<any> };

/** Slonik's own transaction, which inside another one is a savepoint. */
const around: Around = (c, f) => c.transaction(f);
const kind: Kind = { ...postgres, driver, pool: (c) => typeof c.end === "function", begin: around, nest: around };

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
