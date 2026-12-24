// reylo/adapters/turso: @tursodatabase/database, Turso's own engine.
import { adapt, batched, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Batches, Drizzle } from "../adapter-types.ts";
import type { AnyClient } from "../definition.ts";
import { turso as driver, tursoBatch } from "../drivers-sqlite.ts";
import { sqlite } from "../sqlite-kind.ts";

/** An `@tursodatabase/database` database, or the transaction its `transactionAsync()` gives: not `@tursodatabase/serverless`'s connection, which has `reconnect()`. */
export type Client = { prepare(sql: string): unknown; exec(sql: string): Promise<unknown>; all(...args: any[]): Promise<unknown[]>; readonly reconnect?: never; getDatabaseInstance?: never };

const own = sqlite((c, sql) => c.exec(sql));
/** Whether a transaction is open: a database says so, and the handle transactionAsync() gives says whether its own still is. */
const within = (c: AnyClient) => !!(c.inTransaction ?? c.open);
const kind: Kind = {
  ...own,
  driver,
  within,
  // Its own transaction (0.8 and later) keeps the database's other calls waiting, one the app makes on
  // the database itself included. It waits for the app's own transactionAsync(), and refuses to open
  // inside a transaction the app opened in SQL.
  async begin(c, f, gone) {
    let started = false;
    try {
      if (typeof c.transactionAsync === "function") return await c.transactionAsync((tx: AnyClient) => ((started = true), f(tx)))[c.readonly ? "deferred" : "immediate"]();
    } catch (error) {
      if (started || !/within a transaction/.test((error as Error)?.message)) throw error;
    }
    // Inside one, the savepoint goes at once: after a rollback of the app's, it would open a transaction that nothing ends.
    return (within(c) ? own.nest : own.begin)(c, f, gone);
  },
};

/** Reylo on an `@tursodatabase/database` database. */
export interface Reylo extends AsyncTransaction<"sqlite">, Batches<"sqlite"> {}
export type Transaction = AsyncTransaction<"sqlite">;

/**
 * Runs queries on an `@tursodatabase/database` database:
 *
 * ```ts
 * const db = reylo(await connect("app.db"));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "sqlite">): Reylo {
  const c = under(client);
  return adapt(kind, c, (queries) => batched(driver, c, tursoBatch(c), queries));
}
