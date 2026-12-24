// reylo/adapters/sql.js: sql.js, SQLite in WebAssembly.
import { adaptSync, under, type SyncKind } from "../adapter.ts";
import type { Drizzle, SyncTransaction } from "../adapter-types.ts";
import { sqlJs as driver } from "../drivers-sqlite.ts";
import { readSqliteError as readError } from "../query-error.ts";

/** sql.js's Database. */
export type Client = { prepare(sql: string): { step(): boolean }; exec(sql: string): unknown; getRowsModified(): number };

const kind: SyncKind = { driver, readError, say: (c, sql) => c.exec(sql) };

/** Reylo on a sql.js database, which answers at once. */
export interface Reylo extends SyncTransaction<"sqlite"> {}
export type Transaction = SyncTransaction<"sqlite">;

/**
 * Runs queries on a sql.js database, with no promise to await:
 *
 * ```ts
 * const db = reylo(new SQL.Database());
 * const user = db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "sync">): Reylo => adaptSync(kind, under(client));
