// reylo/pglite: PGlite, Postgres in WebAssembly.
import { adapt, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { pglite as driver } from "../drivers-postgres.ts";
import { nest, postgres } from "../postgres-kind.ts";

/** A PGlite database, or the transaction its `transaction()` gives. */
export type Client = { query(text: string, params?: any[], options?: any): Promise<{ rows: unknown[] }>; exec(text: string): Promise<unknown> };

const kind: Kind = {
  ...postgres,
  driver,
  begin: (c, f, gone) => (typeof c.transaction === "function" ? c.transaction(f) : kind.nest!(c, f, gone)),
  nest: (c, f, gone) => nest((sql) => c.exec(sql), () => f(c), gone),
};

/** Reylo on a PGlite database. */
export interface Reylo extends AsyncTransaction<"postgres"> {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a PGlite database:
 *
 * ```ts
 * const db = reylo(new PGlite());
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client>): Reylo => adapt(kind, under(client));
