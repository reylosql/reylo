// reylo/durable-objects: a Cloudflare Durable Object's own SQLite database.
import { adaptSync, type SyncKind } from "../adapter.ts";
import type { Drizzle, SyncTransaction } from "../adapter-types.ts";
import { durableObject as driver } from "../drivers-sqlite.ts";
import { readSqliteError as readError } from "../query-error.ts";

/** A SQLite-backed Durable Object's storage, `ctx.storage`. */
export type Client = { readonly sql: { exec(query: string, ...bindings: any[]): { toArray(): unknown[] } }; transactionSync<T>(f: () => T): T };

const kind: SyncKind = { driver, readError, around: (c, f) => c.transactionSync(f) };

/** Reylo on a Durable Object's storage, which answers at once. */
export interface Reylo extends SyncTransaction<"sqlite"> {}
export type Transaction = SyncTransaction<"sqlite">;

/**
 * Runs queries on a Durable Object's storage, with no promise to await:
 *
 * ```ts
 * const db = reylo(ctx.storage);
 * const user = db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client>): Reylo => adaptSync(kind, "$client" in client ? (client.$client as never) : (client as never));
