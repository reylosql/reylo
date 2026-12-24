// reylo/adapters/better-sqlite3: better-sqlite3, and the databases with its API: libsql's and
// Turso's compat one.
import { adaptSync, under, type SyncKind } from "../adapter.ts";
import type { Drizzle, SyncTransaction } from "../adapter-types.ts";
import { syncSqlite as driver } from "../drivers-sqlite.ts";
import { readSqliteError as readError } from "../query-error.ts";

/** A better-sqlite3 Database, or one with its API: libsql's, or `@tursodatabase/database/compat`'s. */
export type Client = { prepare(sql: string): { all(...params: any[]): unknown[] }; exec(sql: string): unknown };

const kind: SyncKind = { driver, readError, say: (c, sql) => c.exec(sql) };

/** Reylo on a better-sqlite3 database, which answers at once. */
export interface Reylo extends SyncTransaction<"sqlite"> {}
export type Transaction = SyncTransaction<"sqlite">;

/**
 * Runs queries on a better-sqlite3 database, with no promise to await:
 *
 * ```ts
 * const db = reylo(new Database("app.db"));
 * const user = db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "sync">): Reylo => adaptSync(kind, under(client));
