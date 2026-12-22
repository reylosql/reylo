// What the Postgres adapters share: a transaction's statements, and what a failed one ends.
import { between, savepoint, TRANSACTION, TransactionError, type Kind } from "./adapter.ts";
import { readPostgresError } from "./query-error.ts";

/** Postgres's half of an adapter: a failed statement ends the level of the transaction it ran in. */
export const postgres = { readError: readPostgresError, lost: () => 1 } satisfies Partial<Kind>;

type Say = (sql: string) => Promise<{ command?: string } | void>;

/** Postgres answers a COMMIT with ROLLBACK where a statement failed in the transaction, the app's own on the connection included. */
const kept = (say: Say) => async (sql: string) => {
  const result = await say(sql);
  if (sql === "commit" && result?.command === "ROLLBACK") throw new TransactionError("Postgres rolled this transaction back rather than commit it, since a statement had failed in it.");
};

/** `f` in a transaction on a connection of its own, which the pool lent. */
export const begin = <T>(say: Say, f: () => Promise<T>, gone: () => boolean, broken: () => void): Promise<T> => between(kept(say), TRANSACTION, f, gone, broken);

/** `f` in a transaction inside another one, on its connection. */
export const nest = <T>(say: Say, f: () => Promise<T>, gone: () => boolean): Promise<T> => between(say, savepoint(), f, gone);

/** `f` in a transaction on a connection the app holds, which may be in one of its own already: Postgres takes a savepoint only there. */
export async function beginOrNest<T>(say: Say, f: () => Promise<T>, gone: () => boolean): Promise<T> {
  const [start, ...rest] = savepoint();
  try {
    await say(start!);
  } catch (error) {
    if ((error as { code?: unknown })?.code !== "25P01") throw error;
    return begin(say, f, gone, () => {});
  }
  return between(say, [undefined, ...rest], f, gone);
}
