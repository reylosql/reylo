// reylo/adapters/sqlite: the sqlite package, sqlite3 with promises.
import { adapt, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { sqlitePackage as driver } from "../drivers-sqlite.ts";
import { sqlite } from "../sqlite-kind.ts";

/** The database the `sqlite` package's `open()` resolves to. */
export type Client = { all(sql: string, ...params: any[]): Promise<unknown>; exec(sql: string): Promise<void>; getDatabaseInstance(): unknown };

/** Its database wraps the sqlite3 one, which reylo/adapters/sqlite3 takes. */
const kind: Kind = { ...sqlite((c, sql) => c.exec(sql)), driver, connection: (c) => c.getDatabaseInstance() ?? c };

/** Reylo on a `sqlite` package database. */
export interface Reylo extends AsyncTransaction<"sqlite"> {}
export type Transaction = AsyncTransaction<"sqlite">;

/**
 * Runs queries on a `sqlite` package database:
 *
 * ```ts
 * const db = reylo(await open({ filename: "app.db", driver: sqlite3.Database }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
