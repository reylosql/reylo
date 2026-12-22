// reylo/bun-sql: Bun.sql, over Postgres, MySQL or SQLite. The client says which, so this adapter
// holds all three.
import { adapt, under, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { bunMysql } from "../drivers-mysql.ts";
import { bunPostgres } from "../drivers-postgres.ts";
import { bunSqlite } from "../drivers-sqlite.ts";
import type { AnyClient } from "../definition.ts";
import { beginOrNest as beginOrNestMysql, mysql } from "../mysql-kind.ts";
import { beginOrNest, postgres } from "../postgres-kind.ts";
import { sqlite } from "../sqlite-kind.ts";

/** Bun's `sql`, a `SQL` client, or a transaction, a savepoint or a reserved connection of one. */
export type Client = { unsafe(text: string, params?: any[]): PromiseLike<unknown[]>; commitDistributed(name: string): Promise<unknown> };

const inside = (c: AnyClient) => typeof c.savepoint === "function";
/** A connection reserve() lent, which the app may have opened a transaction on itself. */
const held = (c: AnyClient) => typeof c.release === "function";
/** Bun.sql's own transaction, or its savepoint inside one; on a held connection, `asked`. */
const own = (asked: Around) => {
  const around: Around = (c, f, gone) => (inside(c) ? c.savepoint(f) : held(c) ? asked(c, f, gone) : c.begin(f));
  return { pool: (c: AnyClient) => !inside(c) && !held(c), begin: around, nest: around };
};
const value = async (c: AnyClient, sql: string) => (await c.unsafe(sql).values())?.[0]?.[0];
const KINDS: Readonly<Record<string, Kind>> = {
  postgres: { ...postgres, driver: bunPostgres, ...own((c, f, gone) => beginOrNest((sql) => c.unsafe(sql), () => f(c), gone)) },
  mysql: { ...mysql(value), driver: bunMysql, ...own(beginOrNestMysql(value)) },
  // One connection, whose every transaction is a savepoint (src/sqlite-kind.ts).
  sqlite: { ...sqlite(value), driver: bunSqlite },
};

/** Reylo on Bun.sql. It takes a query for the database its client is connected to. */
export interface Reylo extends AsyncTransaction<"postgres" | "mysql" | "sqlite"> {}
export type Transaction = AsyncTransaction<"postgres" | "mysql" | "sqlite">;

/**
 * Runs queries on Bun.sql:
 *
 * ```ts
 * const db = reylo(Bun.sql);
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "postgres" | "mysql" | "sqlite">): Reylo {
  const c = under(client);
  const database = c?.options?.adapter === "mariadb" ? "mysql" : (c?.options?.adapter ?? "postgres");
  return adapt(KINDS[database] ?? KINDS.postgres!, c);
}
