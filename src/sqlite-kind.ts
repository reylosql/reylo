// What the SQLite adapters share. Every transaction is a savepoint: SQLite opens a transaction for
// one where none is open, which its release commits, so a connection the app holds in a
// transaction of its own is no case apart.
import { between, savepoint, type Kind, type Lost } from "./adapter.ts";
import type { AnyClient } from "./definition.ts";
import { readSqliteError } from "./query-error.ts";

/** A SQLite adapter's half where the client answers through a promise and each connection's transaction is its own: `say` runs a statement. */
export const sqlite = (say: (c: AnyClient, sql: string) => Promise<unknown>) =>
  ({
    readError: readSqliteError,
    // A full disk or a trigger's `raise(rollback)` undoes the whole transaction, and each statement
    // after it would commit by itself. SQLite takes a `begin` only where no transaction is open.
    async lost(c, _): Promise<Lost> {
      try {
        await say(c, "begin");
      } catch {
        return 0;
      }
      await say(c, "rollback");
      return 2;
    },
    begin: (c, f, gone) => between((sql) => say(c, sql), savepoint(), () => f(c), gone, () => {}),
    nest: (c, f, gone) => between((sql) => say(c, sql), savepoint(), () => f(c), gone),
  }) satisfies Partial<Kind>;
