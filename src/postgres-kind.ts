// What the Postgres adapters share: a transaction's statements, and what a failed one ends.
import { between, savepoint, TRANSACTION, TransactionError, type Kind } from "./adapter.ts";
import { readPostgresError } from "./query-error.ts";

/** Postgres's half of an adapter: a failed statement ends the level of the transaction it ran in. */
export const postgres = { readError: readPostgresError, aborts: true } satisfies Partial<Kind>;

type Say = (sql: string) => PromiseLike<{ command?: string } | unknown[] | void>;

/** Postgres answers a COMMIT with ROLLBACK where a statement failed in the transaction, the app's own on the connection included. */
const kept = (say: Say) => async (sql: string) => {
  const result = (await say(sql)) as { command?: string } | undefined;
  if (sql === "commit" && result?.command === "ROLLBACK") throw new TransactionError("Postgres rolled this transaction back, since a statement in it had failed.");
};

/** `f` in a transaction on a connection of its own, which the pool lent. */
export const begin = <T>(say: Say, f: () => Promise<T>, gone: () => boolean, broken = () => {}): Promise<T> => between(kept(say), TRANSACTION, f, gone, broken);

/** `f` in a transaction inside another one, on its connection. */
export const nest = <T>(say: Say, f: () => Promise<T>, gone: () => boolean): Promise<T> => between(say, savepoint(), f, gone);

/**
 * `f` in a transaction on a connection the app holds, which may be in one of its own already, where
 * the driver's own transaction would send a `begin` Postgres ignores and then commit the app's. The
 * server alone knows: it takes a savepoint only inside a transaction (25P01). Outside one, `own`
 * opens it. An Aurora DSQL cluster without savepoints refuses one with 0A000, and inside a
 * transaction the `begin` after it too, since the refused savepoint has failed that transaction.
 */
export async function beginOrNest<T>(say: Say, f: () => Promise<T>, gone: () => boolean, trying?: boolean, own = () => begin(say, f, gone)): Promise<T> {
  if (trying) return guarded(say, f);
  const [start, ...rest] = savepoint();
  try {
    await say(start!);
  } catch (error) {
    if (!["25P01", "0A000"].includes(String(readPostgresError(error)?.code))) throw error;
    return own();
  }
  return between(say, [undefined, ...rest], f, gone);
}

/**
 * One statement, which `f` sends, whose failure leaves a transaction the app opened as it was. Its
 * savepoint goes with it, so that nothing the app sends next, its own rollback too, comes between
 * the two. Outside a transaction Postgres refuses the savepoint, and the statement stands alone.
 * What follows it can fail only where that transaction has ended, or can no longer commit.
 */
async function guarded<T>(say: Say, f: () => Promise<T>): Promise<T> {
  const [start, keep, ...undo] = savepoint();
  const opened = say(start!).then(() => true, () => false);
  const end = async (statements: readonly (string | undefined)[]) => {
    try {
      if (await opened) for (const sql of statements) await say(sql!);
    } catch {}
  };
  try {
    const result = await f();
    await end([keep]);
    return result;
  } catch (error) {
    await end(undo);
    throw error;
  }
}
