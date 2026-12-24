// reylo/adapters/pglite: PGlite, Postgres in WebAssembly.
import { adapt, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { pglite as driver } from "../drivers-postgres.ts";
import type { AnyClient } from "../definition.ts";
import { beginOrNest, nest, postgres } from "../postgres-kind.ts";

/** A PGlite database, or the transaction its `transaction()` gives. */
export type Client = { query(text: string, params?: any[], options?: any): Promise<{ rows: unknown[] }>; exec(text: string): Promise<unknown> };

const kind: Kind = {
  ...postgres,
  driver,
  // Its own transaction keeps the database's other calls waiting, where a `begin` alone lets them
  // in. The transaction it gives has no table of the types the instance parses, so it is given one.
  begin: (c, f, gone, trying) => beginOrNest((sql) => c.exec(sql), () => f(c), gone, trying, () => c.transaction((tx: AnyClient) => f(Object.assign(tx, { parsers: c.parsers })))),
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
export const reylo = (client: Client | Drizzle<Client, "postgres">): Reylo => adapt(kind, under(client));
