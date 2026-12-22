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
 * opens it. Aurora DSQL takes no savepoint at all (0A000), and refuses the `begin` after one inside
 * a transaction, which the refused savepoint has failed.
 */
export async function beginOrNest<T>(say: Say, f: () => Promise<T>, gone: () => boolean, own = () => begin(say, f, gone)): Promise<T> {
  const [start, ...rest] = savepoint();
  try {
    await say(start!);
  } catch (error) {
    if (!["25P01", "0A000"].includes(String(readPostgresError(error)?.code))) throw error;
    return own();
  }
  return between(say, [undefined, ...rest], f, gone);
}
