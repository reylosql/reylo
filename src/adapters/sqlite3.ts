// reylo/sqlite3: the sqlite3 package, whose database answers through callbacks.
import { adapt, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { sqlite3 as driver } from "../drivers-sqlite.ts";
import { sqlite } from "../sqlite-kind.ts";

/** The `sqlite3` package's Database. */
export type Client = { all(sql: string, ...args: any[]): unknown; each(sql: string, ...args: any[]): unknown; exec(sql: string, callback?: any): unknown; getDatabaseInstance?: never };

const kind: Kind = { ...sqlite((c, sql) => new Promise<void>((resolve, reject) => c.exec(sql, (error: Error | null) => (error ? reject(error) : resolve())))), driver };

/** Reylo on a `sqlite3` database. */
export interface Reylo extends AsyncTransaction<"sqlite"> {}
export type Transaction = AsyncTransaction<"sqlite">;

/**
 * Runs queries on a `sqlite3` database:
 *
 * ```ts
 * const db = reylo(new sqlite3.Database("app.db"));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
