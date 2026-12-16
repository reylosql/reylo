// `{ savepoint: true }` on Postgres (src/execute.ts, `SavepointOption`): an error there aborts the
// transaction it is in, even one `.try()` returns, so the statement runs between a savepoint and its
// release, and a rollback to the savepoint where it fails lets the transaction carry on. Postgres
// refuses a savepoint outside a transaction (25P01), which is how a pool is refused, and never ends a
// transaction on an error, so a rollback to the savepoint that fails is the call's error.
//
// postgres.js rejects a transaction's `begin()` with any statement that failed in it, caught or not,
// unless it failed inside the transaction's own `savepoint()`, so there the statement runs in one.
// postgres.js releases none of those savepoints before its transaction ends.
import { execute, lent, SavepointError, unwrapped, type AbortSignal, type AnyClient, type QueryModule } from "./execute.ts";

let savepoints = 0;

/** The savepoint calls of each connection, in turn: the last one's end, which the next waits for. */
const inTurn = new WeakMap<object, Promise<void>>();

/**
 * `run`, the statement, inside a savepoint on `client`: released where it succeeds, rolled back to
 * and released where it fails, and the call ends as the statement did. A connection's savepoints are
 * a stack, so where an app starts several calls at once on one transaction (`Promise.all`), each
 * waits for the one before it to end: a rollback would undo every statement sent since its
 * savepoint, another call's included. A statement sent without the option meanwhile is undone with
 * it, which no queue of Reylo's can prevent. A call whose signal aborts while it waits sends nothing.
 */
export function inSavepoint(query: QueryModule, client: AnyClient, run: (c: AnyClient) => Promise<unknown[]>, signal: AbortSignal | undefined): Promise<unknown[]> {
  const c = unwrapped(query, client);
  // A wrapper lends one connection for the whole of it (a Knex instance's pool would hand each statement its own).
  const held = lent(query, c, (connection) => inSavepoint(query, connection, run, signal), signal);
  if (held) return held;
  const before = inTurn.get(c) ?? Promise.resolve();
  const turn = untilTurn(before, signal).then(() => savepointed(query, client, c, run));
  // The next call waits for this one's turn to end, and for the turns before it, which a call whose signal ended its wait leaves running.
  const ended = Promise.all([before, turn.then(() => {}, () => {})]).then(() => {});
  inTurn.set(c, ended);
  void ended.then(() => {
    if (inTurn.get(c) === ended) inTurn.delete(c);
  });
  return turn;
}

/** `before`, the end of the calls ahead of this one, or a rejection with the signal's reason once it aborts first. */
function untilTurn(before: Promise<void>, signal: AbortSignal | undefined): Promise<void> {
  if (signal === undefined) return before;
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason);
    signal.addEventListener("abort", abort, { once: true });
    void before.then(() => {
      signal.removeEventListener("abort", abort);
      if (signal.aborted) reject(signal.reason);
      else resolve();
    });
  });
}

async function savepointed(query: QueryModule, client: AnyClient, c: AnyClient, run: (c: AnyClient) => Promise<unknown[]>): Promise<unknown[]> {
  if (typeof c.savepoint === "function" && typeof c.typed === "function" && typeof c.commitDistributed !== "function") {
    // postgres.js's savepoint() rejects with the statement's error once it has rolled back to it, and
    // with its own where the savepoint or the rollback failed.
    let entered = false;
    let failed: { error: unknown } | undefined;
    try {
      return await c.savepoint(async (sp: AnyClient) => {
        entered = true;
        try {
          return await run(sp);
        } catch (error) {
          failed = { error };
          throw error;
        }
      });
    } catch (error) {
      if (failed) throw error === failed.error ? error : undoFailed(failed.error, error);
      throw entered ? new SavepointError(`The statement ran, and its savepoint failed: ${messageOf(error)}`, { cause: error }) : await refused(query, error);
    }
  }
  const name = `reylo_${++savepoints}`;
  const send = (text: string) => execute(client as never, statementOnly(query, text));
  try {
    await send(`savepoint ${name}`);
  } catch (error) {
    // A client Reylo can't run on is refused as the statement would be.
    if (error instanceof TypeError) throw error;
    throw await refused(query, error);
  }
  let rows: unknown[];
  try {
    rows = await run(client);
  } catch (error) {
    try {
      await send(`rollback to savepoint ${name}`);
      await send(`release savepoint ${name}`);
    } catch (failed) {
      throw undoFailed(error, failed);
    }
    throw error;
  }
  try {
    await send(`release savepoint ${name}`);
  } catch (error) {
    throw new SavepointError(`The statement ran, and releasing its savepoint failed: ${messageOf(error)}`, { cause: error });
  }
  return rows;
}

/** A statement of Reylo's own, with no parameters and no rows, run on the drivers the query runs on. */
function statementOnly(query: QueryModule, text: string): QueryModule {
  return { dialect: query.dialect, runtime: query.runtime, drivers: query.drivers, sql: text, text, params: [], order: [], marks: [], columns: [], cardinality: "none", readOnly: false, source: query.source };
}

/** The error of a savepoint Postgres would not take: outside a transaction, or for another reason it names. */
async function refused(query: QueryModule, error: unknown): Promise<SavepointError> {
  const read = (await query.runtime.readError(error)) as { code?: unknown } | undefined;
  return new SavepointError(read?.code === "25P01" ? "{ savepoint: true } needs a transaction, and this client is outside one: pass the client of a transaction, never a pool." : `The savepoint before the statement failed: ${messageOf(error)}`, { cause: error });
}

/** A rollback to the savepoint that failed after the statement did, which leaves the transaction aborted: the statement's error is its cause, to read as `.try()` would have. */
function undoFailed(error: unknown, failed: unknown): SavepointError {
  return new SavepointError(`The statement failed, and rolling back to its savepoint failed too, which leaves the transaction aborted: ${messageOf(failed)}`, { cause: error });
}

const messageOf = (e: unknown): string => (e instanceof Error ? e.message : String(e));
