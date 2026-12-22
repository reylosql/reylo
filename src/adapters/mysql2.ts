// reylo/mysql2: mysql2, from its promise and its callback API.
import { adapt, under, type Kind } from "../adapter.ts";
import type { Drizzle, Transaction } from "../adapter-types.ts";
import { isPool, mysql2 as driver, promised } from "../drivers-mysql.ts";
import { mysql, mysqlTransaction, type Say } from "../mysql-kind.ts";

/** A `mysql2` pool or connection, from `mysql2/promise` or `mysql2`. */
export type Client = { execute(...args: any[]): unknown; query(...args: any[]): unknown; format(sql: string, values?: any): string };

export const say: Say = async (c, sql) => {
  const [rows] = await promised(c).query({ sql, rowsAsArray: true });
  return rows?.[0]?.[0];
};
export const kind: Kind = { ...mysql(say), driver, pool: isPool, begin: mysqlTransaction(say, isPool, (c) => promised(c).getConnection()) };

/** Reylo on a `mysql2` pool or connection. */
export interface Reylo extends Transaction<"mysql"> {}
export type { Transaction };

/**
 * Runs queries on a `mysql2` pool or connection:
 *
 * ```ts
 * const db = reylo(createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client | Drizzle<Client>): Reylo => adapt(kind, under(client));
