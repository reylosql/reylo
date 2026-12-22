// reylo/turso: @tursodatabase/database, Turso's own engine.
import { adapt, batched, under, type Kind } from "../adapter.ts";
import type { Batches, Drizzle, Transaction } from "../adapter-types.ts";
import { turso as driver, tursoBatch } from "../drivers-sqlite.ts";
import { sqlite } from "../sqlite-kind.ts";

/** An `@tursodatabase/database` database, or the transaction its `transactionAsync()` gives: not `@tursodatabase/serverless`'s connection, which has `reconnect()`. */
export type Client = { prepare(sql: string): unknown; exec(sql: string): Promise<unknown>; all(...args: any[]): Promise<unknown[]>; readonly reconnect?: never };

const own = sqlite((c, sql) => c.exec(sql));
const kind: Kind = { ...own, driver, begin: (c, f, gone) => (typeof c.transactionAsync === "function" ? c.transactionAsync(f)() : own.begin(c, f, gone)) };

/** Reylo on an `@tursodatabase/database` database. */
export interface Reylo extends Transaction<"sqlite">, Batches<"sqlite"> {}
export type { Transaction };

/**
 * Runs queries on an `@tursodatabase/database` database:
 *
 * ```ts
 * const db = reylo(await connect("app.db"));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client>): Reylo {
  const c = under(client);
  return adapt(kind, c, (queries) => batched(driver, c, tursoBatch(c), queries));
}
