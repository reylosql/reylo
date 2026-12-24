// reylo/adapters/sqlite-wasm: @sqlite.org/sqlite-wasm, SQLite in WebAssembly.
import { adaptSync, under, type SyncKind } from "../adapter.ts";
import type { Drizzle, SyncTransaction } from "../adapter-types.ts";
import { sqliteWasm as driver } from "../drivers-sqlite.ts";
import { readSqliteError as readError } from "../query-error.ts";

/** The `oo1` Database of `@sqlite.org/sqlite-wasm`, or its `OpfsDb` or `OpfsSAHPoolDb`. */
export type Client = { prepare(sql: string): { step(): boolean }; exec(...args: any[]): unknown; selectObjects(...args: any[]): unknown[] };

const kind: SyncKind = { driver, readError, say: (c, sql) => c.exec(sql) };

/** Reylo on a SQLite Wasm database, which answers at once. */
export interface Reylo extends SyncTransaction<"sqlite"> {}
export type Transaction = SyncTransaction<"sqlite">;

/**
 * Runs queries on a SQLite Wasm database, with no promise to await:
 *
 * ```ts
 * const db = reylo(new sqlite3.oo1.DB("/app.db"));
 * const user = db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client, "sync">): Reylo => adaptSync(kind, under(client));
