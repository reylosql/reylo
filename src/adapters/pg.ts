// reylo/adapters/pg: node-postgres, and the pools and clients of its shape, Neon's and
// @vercel/postgres's.
import { adapt, appEnded, holding, TransactionError, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { idle, isPgPool, pg as driver } from "../drivers-postgres.ts";
import type { AnyClient } from "../definition.ts";
import { begin, beginOrNest, nest, postgres } from "../postgres-kind.ts";
import type { Streams } from "../stream.ts";
import { streamPg } from "../stream-pg.ts";

/** A `pg` Pool or Client, a client the pool lent, or one of its shape: Neon's and `@vercel/postgres`'s. */
export type Client = { query(text: string, values?: any[]): PromiseLike<{ rows: unknown[] }>; connect(...args: any[]): unknown; on(...args: any[]): unknown; begin?: never };

const ignore = () => {};
/** Whether the client says it is in no transaction (pg 8.18 and later), which it knows once the server has answered all it was sent. */
const outsideOne = (c: AnyClient) => !c.pipeline && c.readyForQuery === true && c.getTransactionStatus?.() === "I";

const within = (c: AnyClient) => !c._ended && ["T", "E"].includes(c.getTransactionStatus?.());
const busy = (c: AnyClient) => !c._ended && c.readyForQuery === false;

// A new BEGIN can have answered by the time a waiting call resumes. Postgres reports the
// return to idle in between, even if the app never gave the connection back to the pool.
type Active = { ended: boolean };
const transactions = new WeakMap<AnyClient, Active>();
function transaction(c: AnyClient, app: boolean): Active {
  const known = transactions.get(c);
  if (known) return known;
  const connection = c.connection, current = { ended: false };
  const answered = ({ status }: { status: string }) => {
    if (status !== "I") return;
    current.ended = true;
    if (app) appEnded(c);
    transactions.delete(c);
    connection.off?.("readyForQuery", answered);
  };
  connection?.on?.("readyForQuery", answered);
  transactions.set(c, current);
  return current;
}

const pool: Kind = {
  ...postgres,
  driver,
  pool: isPgPool,
  async begin(c, f, gone) {
    const own = await c.connect();
    let broken = false;
    // A client whose connection ends while the pool lends it says so in an event, which ends the process where nothing listens.
    own.on?.("error", ignore);
    try {
      return await begin((sql) => own.query(sql), () => f(own), gone, () => (broken = true));
    } finally {
      own.off?.("error", ignore);
      own.release(broken);
    }
  },
  nest: (c, f, gone) => nest((sql) => c.query(sql), () => f(c), gone),
};

/** The app holds this connection. Its rollback can run between the SAVEPOINT and the first statement, or before the last savepoint is released. */
function held(c: AnyClient): Kind {
  let open: Active | undefined;
  const ready = (active = open) => {
    if (!active) return;
    if (!active.ended && busy(c)) return idle(c);
    if (active.ended || (c.getTransactionStatus && !within(c))) throw new TransactionError("The transaction on this connection has ended.");
  };
  const send = async (command: string) => {
    // A failed commit can itself have rolled back the transaction. Keep its error.
    if (command === "rollback" && open?.ended) return;
    for (let wait; (wait = ready()); ) await wait;
    const result = await c.query(command);
    // A successful SAVEPOINT tells us the app opened the transaction, even if BEGIN was pending.
    open ??= transaction(c, command !== "begin");
    return result;
  };
  return {
    ...postgres,
    driver,
    lent: holding,
    // The app may roll back while the statement's money parameter checks the locale.
    guard: (waiting) => {
      if (open || !waiting) return ready;
      let active = transactions.get(c);
      // On older clients, or with BEGIN still pending, the locale query can be the first
      // time we learn that the app opened a transaction.
      if (!active && !outsideOne(c)) c.connection?.once?.("readyForQuery", ({ status }: { status: string }) => {
        if (status === "T") active = transaction(c, true);
      });
      return () => ready(active);
    },
    within: () => {
      if (!within(c)) return false;
      transaction(c, true);
      return true;
    },
    async begin(_, f, gone, trying) {
      const work = () => f(c);
      try {
        if (!outsideOne(c)) return await beginOrNest(send, work, gone, trying);
        return await (trying ? work() : begin(send, work, gone));
      } finally {
        open = undefined;
      }
    },
    nest: (_, f, gone) => nest(send, () => f(c), gone),
  };
}

/** Reylo on a `pg` Pool or Client, or on Neon's or `@vercel/postgres`'s. */
export interface Reylo extends AsyncTransaction<"postgres">, Streams {}
export type Transaction = AsyncTransaction<"postgres">;

/**
 * Runs queries on a `pg` client:
 *
 * ```ts
 * const db = reylo(new Pool());
 * const user = await db.run(getUser, { id: 1 });
 * ```
 */
export function reylo(client: Client | Drizzle<Client, "postgres">): Reylo {
  const c = under(client);
  return { ...adapt(c && isPgPool(c) ? pool : held(c), c), stream: streamPg(c) };
}
