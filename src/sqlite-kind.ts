// What the SQLite adapters share: a transaction's statements, and what a failed one ends.
import { between, IMMEDIATE, OPEN, readsOnly, savepoint, type Kind, type Lost } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { readSqliteError } from "./query-error.ts";

/** A SQLite adapter's half where the client answers through a promise and each connection's transaction is its own: `say` runs a statement. */
export const sqlite = (say: (c: AnyClient, sql: string) => PromiseLike<unknown>) => {
  /** Opens a transaction, which SQLite refuses inside another one, the app's own included. */
  const begun = async (c: AnyClient) => {
    try {
      await say(c, "begin");
      return true;
    } catch {
      return false;
    }
  };
  /** Opens the outermost transaction (src/adapter.ts, `IMMEDIATE`), or says the connection is in one already. */
  const opened = async (c: AnyClient) => {
    try {
      await say(c, IMMEDIATE);
      return true;
    } catch (error) {
      if (!(await begun(c))) return false;
      if (readsOnly(error)) return true;
      await say(c, "rollback");
      throw error;
    }
  };
  return {
    readError: readSqliteError,
    // A full disk or a trigger's `raise(rollback)` undoes the whole transaction, and each statement
    // after it would commit by itself.
    async lost(c, _): Promise<Lost> {
      if (!(await begun(c))) return 0;
      await say(c, "rollback");
      return 2;
    },
    // The outermost is no savepoint, though SQLite would take one: where its commit fails, as while
    // another process reads the file, only a rollback ends it.
    async begin(c, f, gone) {
      const outermost = await opened(c);
      return between((sql) => say(c, sql), outermost ? OPEN : savepoint(), () => f(c), gone, outermost ? () => {} : undefined);
    },
    nest: (c, f, gone) => between((sql) => say(c, sql), savepoint(), () => f(c), gone),
  } satisfies Partial<Kind>;
};
