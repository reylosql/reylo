// What the SQLite adapters share: a transaction's statements, and what a failed one ends.
import { between, IMMEDIATE, isInside, OPEN, readsOnly, savepoint, type Kind, type Lost } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { readSqliteError } from "./query-error.ts";

type Say = (c: AnyClient, sql: string) => PromiseLike<unknown>;
/** A statement on the sqlite3 package's database, which answers through callbacks. */
export const onSqlite3: Say = (c, sql) => new Promise<void>((resolve, reject) => c.exec(sql, (error: Error | null) => (error ? reject(error) : resolve())));

/** Whether SQLite took a `begin`, which it refuses inside a transaction, the app's own included. */
const begun = async (say: Say, c: AnyClient) => {
  try {
    await say(c, "begin");
    return true;
  } catch {
    return false;
  }
};

/** Opens a transaction that holds the write lock (src/adapter.ts, `IMMEDIATE`), or takes the lock for the one the connection is in already and says so. */
export const opened = async (say: Say, c: AnyClient): Promise<boolean> => {
  try {
    await say(c, IMMEDIATE);
    return true;
  } catch (error) {
    if (readsOnly(error)) return begun(say, c);
    if (isInside(error)) return false;
    throw error;
  }
};

/** A SQLite adapter's half where the client answers through a promise and each connection's transaction is its own: `say` runs a statement. */
export const sqlite = (say: Say) => ({
  readError: readSqliteError,
  // A full disk or a trigger's `raise(rollback)` undoes the whole transaction, and each statement
  // after it would commit by itself.
  async lost(c, _): Promise<Lost> {
    if (!(await begun(say, c))) return 0;
    await say(c, "rollback");
    return 2;
  },
  // The outermost is no savepoint, though SQLite would take one: where its commit fails, as while
  // another process reads the file, only a rollback ends it.
  async begin(c, f, gone) {
    const outermost = await opened(say, c);
    return between((sql) => say(c, sql), outermost ? OPEN : savepoint(), () => f(c), gone, outermost ? () => {} : undefined);
  },
  nest: (c, f, gone) => between((sql) => say(c, sql), savepoint(), () => f(c), gone),
}) satisfies Partial<Kind>;
