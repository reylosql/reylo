// reylo/mariadb: the mariadb package, from its promise and its callback API.
import { adapt, type Kind } from "../adapter.ts";
import type { Transaction } from "../adapter-types.ts";
import { answer, isPool, mariadb as driver } from "../drivers-mysql.ts";
import { mysql, mysqlTransaction, type Say } from "../mysql-kind.ts";

/** A `mariadb` pool or connection, from `mariadb` or `mariadb/callback`. */
export type Client = { query(...args: any[]): unknown; batch(...args: any[]): unknown; escapeId(id: string): string };

export const say: Say = async (c, sql) => (await answer((done) => c.query({ sql, rowsAsArray: true, metaAsArray: false }, undefined, done)))?.[0]?.[0];
export const kind: Kind = { ...mysql(say), driver, pool: isPool, begin: mysqlTransaction(say, isPool, (c) => answer((done) => c.getConnection(done))) };

/** Reylo on a `mariadb` pool or connection. */
export interface Reylo extends Transaction<"mysql"> {}
export type { Transaction };

/**
 * Runs queries on a `mariadb` pool or connection:
 *
 * ```ts
 * const db = reylo(createPool(process.env.DATABASE_URL));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export const reylo = (client: Client): Reylo => adapt(kind, client as never);
