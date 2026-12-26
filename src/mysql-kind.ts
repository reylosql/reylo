// What the MySQL adapters share: a transaction's statements, and what a failed one ends.
import { between, holding, savepoint, TRANSACTION, TransactionError, type Around, type Kind, type Lost } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { answer, isPool, promised } from "./drivers-mysql.ts";
import { readMysqlError } from "./query-error.ts";
import type { Driver } from "./statement.ts";

/** A statement of Reylo's own on a connection. */
export type Say = (c: AnyClient, sql: string) => PromiseLike<unknown>;

/** Whether the connection is in a transaction. The server alone knows, and it keeps a savepoint only inside one, so asking for one back tells. Under `autocommit = 0` it says yes to any session, whose next statement opens one. */
async function inside(say: Say, c: AnyClient): Promise<boolean> {
  await say(c, "savepoint reylo");
  try {
    await say(c, "rollback to savepoint reylo");
    return true;
  } catch (error) {
    if (readMysqlError(error)?.errno !== 1305) throw error;
    return false;
  }
}

/** The refusal of what waited behind a deadlock, or a full lock table: each undoes the whole transaction. */
const undone = (error: unknown) => {
  if ([1213, 1206].includes(Number(readMysqlError(error)?.errno))) return new TransactionError("This was not sent: a statement started before it on the same connection failed with an error that undoes a whole transaction, outside which this one would have committed by itself.", { cause: error });
};

/**
 * MySQL's half of an adapter. A failed statement undoes itself alone, but for a deadlock and a few
 * more, such as a procedure that rolls back, or a lock waited for too long where the server is set
 * to: they undo the whole transaction and leave the connection outside one, where each statement
 * after it would commit by itself. So after any other failed statement the server is asked. Where it
 * can't answer, its connection lost, the transaction's end says so.
 */
export const mysql = (say: Say) =>
  ({
    readError: readMysqlError,
    undone,
    lost: async (c, error): Promise<Lost> => (undone(error) || !(await inside(say, c).catch(() => true)) ? 2 : 0),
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

/** A transaction on a connection the app holds, which may be in one of its own already: MySQL's `begin` would commit that one. */
export const beginOrNest = (say: Say): Around => async (c, f, gone) => {
  const nested = await inside(say, c);
  return between((sql) => say(c, sql), nested ? savepoint() : TRANSACTION, () => f(c), gone, nested ? undefined : () => {});
};

export const onMysql2: Say = (c, sql) => promised(c).query(sql);
/** The adapter's kind on a mysql2 pool or connection, whose statements `driver` runs. A promise wrapper holds its connection, and the callback API makes a new wrapper each time it is asked for one. */
export const mysql2Kind = (driver: Driver): Kind => ({ ...mysql(onMysql2), driver, pool: isPool, lent: holding, connection: (c) => c.connection ?? c, begin: mysqlTransaction(onMysql2, isPool, (c) => promised(c).getConnection()) });

export const onMariadb: Say = (c, sql) => answer((done) => c.query(sql, undefined, done));
/** The same on a mariadb pool or connection. */
export const mariadbKind = (driver: Driver): Kind => ({ ...mysql(onMariadb), driver, pool: isPool, lent: holding, begin: mysqlTransaction(onMariadb, isPool, (c) => answer((done) => c.getConnection(done))) });
