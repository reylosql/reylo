// reylo/pg: node-postgres, and the pools and clients of its shape, Neon's and @vercel/postgres's.
import { adapt, under, type Kind } from "../adapter.ts";
import type { AsyncTransaction, Drizzle } from "../adapter-types.ts";
import { isPgPool, pg as driver } from "../drivers-postgres.ts";
import type { AnyClient } from "../definition.ts";
import { begin, beginOrNest, nest, postgres } from "../postgres-kind.ts";
import type { Streams } from "../stream.ts";
import { streamPg } from "../stream-pg.ts";

/** A `pg` Pool or Client, a client the pool lent, or one of its shape: Neon's and `@vercel/postgres`'s. */
export type Client = { query(text: string, values?: any[]): PromiseLike<{ rows: unknown[] }>; connect(...args: any[]): unknown; on(...args: any[]): unknown; begin?: never };

const say = (c: AnyClient) => (sql: string) => c.query(sql);
const ignore = () => {};
/** Whether the client says it is in no transaction (pg 8.18 and later), which it knows once the server has answered all it was sent. */
const outsideOne = (c: AnyClient) => !c.pipeline && c.readyForQuery === true && c.getTransactionStatus?.() === "I";

const kind: Kind = {
  ...postgres,
  driver,
  pool: isPgPool,
  within: (c) => ["T", "E"].includes(c.getTransactionStatus?.()),
  async begin(c, f, gone, outside = () => begin(say(c), () => f(c), gone)) {
    if (!isPgPool(c)) return outsideOne(c) ? outside() : beginOrNest(say(c), () => f(c), gone, outside);
    const own = await c.connect();
    let broken = false;
    // A client whose connection ends while the pool lends it says so in an event, which ends the process where nothing listens.
    own.on?.("error", ignore);
    try {
      return await begin(say(own), () => f(own), gone, () => (broken = true));
    } finally {
      own.off?.("error", ignore);
      own.release(broken);
    }
  },
  nest: (c, f, gone) => nest(say(c), () => f(c), gone),
};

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
  return { ...adapt(kind, c), stream: streamPg(c) };
}
