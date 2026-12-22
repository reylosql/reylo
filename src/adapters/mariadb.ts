// reylo/mariadb: the mariadb package, from its promise and its callback API.
import { adapt } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { mariadb } from "../drivers-mysql.ts";
import { mariadbKind } from "../mysql-kind.ts";

/** A `mariadb` pool or connection, from `mariadb` or `mariadb/callback`. */
export type Client = { query(...args: any[]): unknown; batch(...args: any[]): unknown; escapeId(id: string): string };

/** mariadb sends a statement's EXECUTE once its PREPARE answers, and at once where it has the statement prepared, so one run could overtake another. */
const kind = { ...mariadbKind(mariadb), serial: true } as const;

/** Reylo on a `mariadb` pool or connection. */
export interface Reylo extends AsyncTransaction<"mysql"> {}
export type Transaction = AsyncTransaction<"mysql">;

/**
 * Runs queries on a `mariadb` pool or connection:
 *
 * ```ts
 * const db = reylo(createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
