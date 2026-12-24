// reylo/adapters/knex: a Knex instance over pg, mysql2, mariadb, better-sqlite3 or sqlite3. The
// instance says which, so this adapter holds them all.
import { adapt, between, OPEN, type Around, type Kind } from "../adapter.ts";
import type { AsyncTransaction } from "../adapter-types.ts";
import { checkedOut } from "../cancel.ts";
import { mariadb, mysql2 } from "../drivers-mysql.ts";
import { pg } from "../drivers-postgres.ts";
import { sqlite3, syncSqlite } from "../drivers-sqlite.ts";
import type { AnyClient } from "../definition.ts";
import { mysql, onMariadb, onMysql2, type Say } from "../mysql-kind.ts";
import { postgres } from "../postgres-kind.ts";
import { onSqlite3, opened, sqlite } from "../sqlite-kind.ts";
import type { Driver } from "../statement.ts";

/** A Knex instance, or a transaction of one. */
export type Client = { raw(...args: any[]): unknown; transaction(...args: any[]): Promise<any>; readonly client: any };

/** `driver` on a connection the instance lends for each statement: a transaction's own, which its release leaves in place. */
const lent = (driver: Driver, name: string): Driver => ({
  ...driver,
  label: `a Knex instance over ${name}`,
  is: (c) => typeof c.client?.acquireConnection === "function",
  async run(knex, q, bound) {
    const open = () => {
      if (knex.isCompleted?.()) throw new Error("This Knex transaction has committed or rolled back, and its connection is back in the pool.");
    };
    open();
    const { client } = knex;
    const connection = await checkedOut<AnyClient>(client.acquireConnection(), bound.signal, (c) => client.releaseConnection(c));
    try {
      // It may have ended while its connection was asked for.
      open();
      return driver.run ? await driver.run(connection, q, bound) : driver.sync!(connection, q, bound);
    } finally {
      await client.releaseConnection(connection);
    }
  },
});

/** Knex's own transaction, which inside another one is a savepoint. By default it resolves where the callback throws `undefined`. */
const around: Around = (c, f) => c.transaction(f, { doNotRejectOnRollback: false });
const own = { within: (c: AnyClient) => !!c.isTransaction && !c.isCompleted?.(), pool: (c: AnyClient) => !c.isTransaction, begin: around, nest: around };
/** A statement of Reylo's own on the connection of a transaction, sent as its queries are, past Knex: one SQLite is asked to refuse would reach the app's `query-error` listeners. */
const past = (say: Say): Say => async (c, sql) => {
  const connection = await c.client.acquireConnection();
  try {
    return await say(connection, sql);
  } finally {
    await c.client.releaseConnection(connection);
  }
};
/** Where a commit fails, as while another process reads the file, Knex gives the connection back with its transaction still open, and it opens one that takes no write lock. So this one takes the lock in Knex's, which keeps the settings SQLite clears as a transaction ends, and ends inside it, leaving Knex an empty one to commit. */
const onSqlite = (say: Say) => ({
  ...sqlite(say),
  ...own,
  begin: (c, f, gone) => (c.isTransaction ? around(c, f, gone) : around(c, async (tx) => {
    await opened(say, tx);
    return between((sql) => say(tx, sql), OPEN, () => f(tx), gone, () => {}).finally(() => say(tx, "begin"));
  }, gone)),
}) satisfies Partial<Kind>;
const KINDS: Readonly<Record<string, Kind>> = {
  pg: { ...postgres, driver: lent(pg, "pg"), ...own },
  mysql2: { ...mysql(past(onMysql2)), driver: lent(mysql2, "mysql2"), ...own },
  mariadb: { ...mysql(past(onMariadb)), driver: lent(mariadb, "mariadb"), ...own, serial: () => true },
  "better-sqlite3": { ...onSqlite(past(async (c, sql) => c.exec(sql))), driver: lent(syncSqlite, "better-sqlite3") },
  sqlite3: { ...onSqlite(past(onSqlite3)), driver: lent(sqlite3, "sqlite3") },
};

/** Reylo on a Knex instance. It takes a query for the instance's own database. */
export interface Reylo extends AsyncTransaction<"postgres" | "mysql" | "sqlite"> {}
export type Transaction = AsyncTransaction<"postgres" | "mysql" | "sqlite">;

/**
 * Runs queries on a Knex instance:
 *
 * ```ts
 * const db = reylo(knex({ client: "pg", connection: process.env.DATABASE_URL }));
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client): Reylo {
  const driver = client?.client?.driverName;
  const kind = KINDS[driver];
  if (!kind) throw new TypeError(`This reylo() takes a Knex instance over ${Object.keys(KINDS).join(", ")}, and was given ${driver ? `one over ${driver}` : String(client?.constructor?.name ?? client)}.`);
  return adapt(kind, client as never);
}
