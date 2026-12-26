// reylo/adapters/pg: node-postgres, and the pools and clients of its shape, Neon's and
// @vercel/postgres's.
import { adapt, TransactionError, under, type Kind } from "../adapter.ts";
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
const busy = (c: AnyClient) => !c._ended && c.getTransactionStatus && c.readyForQuery === false;

/** pg-pool lends the same object again, with a new release function for each checkout. */
function checkout(client: AnyClient): Kind {
  const release = client?.release;
  const current = () => client.release === release;
  const ended = () => new TransactionError("The transaction on this connection has ended.");

  /** The app's rollback may already be in flight as a savepoint ends. Neither its release nor its undo belongs in the next transaction. */
  const say = (c: AnyClient) => {
    let open = false;
    return async (sql: string) => {
      while (open && current() && busy(c)) await idle(c);
      if (!current() || (open && c.getTransactionStatus && !within(c))) {
        // A failed commit can itself have rolled back the transaction. Keep its error.
        if (sql === "rollback") return;
        throw ended();
      }
      const result = await c.query(sql);
      open = true;
      return result;
    };
  };

  return {
    ...postgres,
    driver: {
      ...driver,
      run(c, q, bound) {
        // A BEGIN still in flight when the callback was queued isn't in pg's transaction status yet.
        if (!current()) throw ended();
        return driver.run!(c, q, bound);
      },
    },
    pool: isPgPool,
    connection: () => typeof release === "function" ? release : client,
    within: (c) => current() && within(c),
    settled: (c) => current() && busy(c) ? idle(c).then(() => within(c)) : undefined,
    async begin(c, f, gone, trying) {
      if (!isPgPool(c)) return !outsideOne(c) ? beginOrNest(say(c), () => f(c), gone, trying) : trying ? f(c) : begin(say(c), () => f(c), gone);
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
    nest: (c, f, gone) => nest(say(c), () => f(c), gone),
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
  return { ...adapt(checkout(c), c), stream: streamPg(c) };
}
