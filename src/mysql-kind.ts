// What the MySQL adapters share: a transaction's statements, and what a failed one ends.
import { between, savepoint, TRANSACTION, type Around, type Kind, type Lost } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { answer, isPool, promised } from "./drivers-mysql.ts";
import { readMysqlError } from "./query-error.ts";
import type { Driver } from "./statement.ts";

/** A statement of Reylo's own on a connection, and its first row's first value. */
export type Say = (c: AnyClient, sql: string) => Promise<unknown>;

/**
 * MySQL's half of an adapter. A failed statement undoes itself alone, but for a deadlock, which
 * undoes the whole transaction and leaves the connection outside one, where each statement after
 * it would commit by itself; and a lock waited for too long, where the server is set to.
 */
export const mysql = (say: Say) =>
  ({
    readError: readMysqlError,
    async lost(c, error): Promise<Lost> {
      const { errno } = readMysqlError(error) ?? {};
      return errno === 1213 || (errno === 1205 && Number(await say(c, "select @@innodb_rollback_on_timeout"))) ? 2 : 0;
    },
    nest: (c, f, gone) => between((sql) => say(c, sql), savepoint(), () => f(c), gone),
  }) satisfies Partial<Kind>;

/** A transaction on a connection `take` checks out of a pool, given back or destroyed after, or on one the app holds. */
const mysqlTransaction = (say: Say, pool: (c: AnyClient) => boolean, take: (c: AnyClient) => Promise<AnyClient>): Around => async (c, f, gone) => {
  if (!pool(c)) return beginOrNest(say)(c, f, gone);
  const own = await take(c);
  let broken = false;
  try {
    return await between((sql) => say(own, sql), TRANSACTION, () => f(own), gone, () => (broken = true));
  } finally {
    broken ? own.destroy() : await own.release();
  }
};

/**
 * A transaction on a connection the app holds, which may be in one of its own already: MySQL's
 * `begin` would commit that one. The server keeps a savepoint only inside a transaction, so asking
 * for one back tells.
 */
export const beginOrNest = (say: Say): Around => async (c, f, gone) => {
  const [start, , back, end] = savepoint();
  await say(c, start!);
  let inside = true;
  try {
    await say(c, back!);
    await say(c, end!);
  } catch (error) {
    if (readMysqlError(error)?.errno !== 1305) throw error;
    inside = false;
  }
  return between((sql) => say(c, sql), inside ? savepoint() : TRANSACTION, () => f(c), gone, inside ? undefined : () => {});
};

const onMysql2: Say = async (c, sql) => {
  const [rows] = await promised(c).query({ sql, rowsAsArray: true });
  return rows?.[0]?.[0];
};
/** The adapter's kind on a mysql2 pool or connection, whose statements `driver` runs. */
export const mysql2Kind = (driver: Driver): Kind => ({ ...mysql(onMysql2), driver, pool: isPool, begin: mysqlTransaction(onMysql2, isPool, (c) => promised(c).getConnection()) });

const onMariadb: Say = async (c, sql) => (await answer((done) => c.query({ sql, rowsAsArray: true, metaAsArray: false }, undefined, done)))?.[0]?.[0];
/** The same on a mariadb pool or connection. */
export const mariadbKind = (driver: Driver): Kind => ({ ...mysql(onMariadb), driver, pool: isPool, begin: mysqlTransaction(onMariadb, isPool, (c) => answer((done) => c.getConnection(done))) });
