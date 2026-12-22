// reylo/libsql: @libsql/client, for libSQL and Turso Cloud.
import { adapt, batched, between, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Batches, Drizzle } from "../adapter-types.ts";
import { libsql as driver, libsqlBatch } from "../drivers-sqlite.ts";
import { sqlite } from "../sqlite-kind.ts";

/** An `@libsql/client` Client, or a transaction of one. */
export type Client = { execute(...args: any[]): Promise<{ rows: unknown[] }>; executeMultiple(sql: string): Promise<unknown>; batch(statements: any[], mode?: any): Promise<unknown[]> };

const own = sqlite((c, sql) => c.execute(sql));
const kind: Kind = {
  ...own,
  driver,
  pool: (c) => typeof c.transaction === "function",
  async begin(c, f, gone) {
    if (typeof c.transaction !== "function") return own.nest(c, f, gone);
    const tx = await c.transaction("write");
    try {
      return await between((sql) => tx[sql](), [undefined, "commit", "rollback"], () => f(tx), gone, () => {});
    } finally {
      tx.close();
    }
  },
  // The client closes a transaction the database has undone.
  lost: async (c, error) => (c.closed ? 2 : own.lost(c, error)),
};

/** Reylo on an `@libsql/client` client. */
export interface Reylo extends AsyncTransaction<"sqlite">, Batches<"sqlite"> {}
export type Transaction = AsyncTransaction<"sqlite">;

/**
 * Runs queries on an `@libsql/client` client:
 *
 * ```ts
 * const db = reylo(createClient({ url: process.env.DATABASE_URL }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "sqlite">): Reylo {
  const c = under(client);
  return adapt(kind, c, (queries) => batched(driver, c, libsqlBatch(c), queries));
}
